//! Private path-style S3. All requests are synchronous and signed by libcurl.
use super::{Backend, File, Key, Object, Path, Read, Seek, Store, Usage, Write, io};
use curl::easy::{Easy, List};
use io::ErrorKind::{InvalidData, InvalidInput};
use serde::Deserialize;
use std::time::Duration;
const MAX_OBJECT: u64 = 17 * 1024 * 1024;
const TOKEN: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bucket {
    endpoint: String,
    bucket: String,
    region: String,
    access_key: String,
    secret_key: String,
}

impl Store {
    pub fn s3(config: &Path) -> io::Result<Self> {
        let bucket: Bucket =
            serde_json::from_reader(File::open(config)?.take(16384)).map_err(|_| InvalidInput)?;
        bucket.validate()?;
        Ok(Self(Backend::Bucket(bucket)))
    }
}

#[derive(Deserialize)]
struct Page {
    #[serde(rename = "Contents", default)]
    entries: Vec<Entry>,
    #[serde(rename = "NextContinuationToken")]
    next: Option<String>,
    #[serde(rename = "IsTruncated")]
    truncated: bool,
}
#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "Key")]
    key: String,
    #[serde(rename = "Size")]
    size: u64,
    #[serde(rename = "LastModified")]
    modified: String,
}

enum Request<'a> {
    Put(&'a [u8]),
    Range(u64, u64),
    Head(u64),
    Delete,
    List,
}

impl Bucket {
    fn validate(&self) -> io::Result<()> {
        let url = url::Url::parse(&self.endpoint).map_err(|_| InvalidInput)?;
        let secure = url.scheme() == "https"
            || (cfg!(test) && url.scheme() == "http" && url.host_str() == Some("127.0.0.1"));
        if !secure
            || url.origin().ascii_serialization() != self.endpoint
            || self.bucket.is_empty()
            || self.region.is_empty()
            || self.access_key.is_empty()
            || self.secret_key.is_empty()
            || !self
                .bucket
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            || !self
                .region
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err(InvalidInput.into());
        }
        Ok(())
    }

    fn request(
        &self,
        suffix: &str,
        action: Request,
        mut output: impl Write,
        mut limit: usize,
    ) -> io::Result<()> {
        let mut client = Easy::new();
        let mut setup = || -> Result<u32, curl::Error> {
            client.url(&format!("{}/{}{}", self.endpoint, self.bucket, suffix))?;
            client.proxy("")?;
            client.timeout(Duration::from_secs(10))?;
            client.connect_timeout(Duration::from_secs(3))?;
            client.aws_sigv4(&format!("aws:amz:{}:s3", self.region))?;
            client.username(&self.access_key)?;
            client.password(&self.secret_key)?;
            match action {
                Request::Put(data) => {
                    use sha2::{Digest, Sha256};
                    let mut headers = List::new();
                    headers.append("If-None-Match: *")?;
                    headers.append("Content-Type: application/octet-stream")?;
                    headers.append(&format!(
                        "x-amz-content-sha256: {}",
                        hex::encode(Sha256::digest(data))
                    ))?;
                    client.http_headers(headers)?;
                    client.post_fields_copy(data)?;
                    client.custom_request("PUT")?;
                }
                Request::Head(_) => client.nobody(true)?,
                Request::Range(start, end) => client.range(&format!("{start}-{end}"))?,
                Request::Delete => client.custom_request("DELETE")?,
                Request::List => {}
            }
            {
                let mut tx = client.transfer();
                tx.write_function(|data| {
                    if data.len() > limit || output.write_all(data).is_err() {
                        return Ok(0);
                    }
                    limit -= data.len();
                    Ok(data.len())
                })?;
                tx.perform()?;
            }
            client.response_code()
        };
        // Do not surface URLs, credentials or service error bodies.
        let code = setup().map_err(|_| io::Error::other("S3 transfer failed"))?;
        match (action, code) {
            (Request::Put(_) | Request::List, 200)
            | (Request::Delete, 204)
            | (Request::Range(..), 206) => Ok(()),
            (Request::Head(minimum), 200) => {
                let size = client.content_length_download().map_err(|_| InvalidData)?;
                if size >= minimum as f64 {
                    Ok(())
                } else {
                    Err(InvalidInput.into())
                }
            }
            (Request::Put(_), 412) => Err(io::ErrorKind::AlreadyExists.into()),
            (_, 404) => Err(io::ErrorKind::NotFound.into()),
            (_, 416) => Err(InvalidInput.into()),
            _ => Err(io::Error::other("unexpected S3 response")),
        }
    }

    pub(super) fn create(&self, key: Key, input: impl Read, budget: u64) -> io::Result<Object> {
        // Includes the largest normalized PNG output.
        let limit = budget.min(MAX_OBJECT);
        let mut data = Vec::new();
        input.take(limit + 1).read_to_end(&mut data)?;
        let bytes = data.len() as u64;
        if bytes > limit {
            return Err(io::ErrorKind::StorageFull.into());
        }
        if bytes == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        // Never delete on an ambiguous PUT outcome. The orphan pass handles it.
        self.request(
            &format!("/{}", key.as_str()),
            Request::Put(&data),
            io::sink(),
            65536,
        )?;
        Ok(Object { key, bytes })
    }

    pub(super) fn read(&self, key: &Key, offset: u64, length: u64) -> io::Result<io::Take<File>> {
        let end = offset.checked_add(length).ok_or(InvalidInput)?;
        if end > MAX_OBJECT {
            return Err(InvalidInput.into());
        }
        let mut file = tempfile::tempfile()?;
        let path = format!("/{}", key.as_str());
        if length == 0 {
            self.request(&path, Request::Head(offset), io::sink(), 0)?;
        } else {
            self.request(
                &path,
                Request::Range(offset, end - 1),
                &mut file,
                length as usize + 65536,
            )?;
            if file.stream_position()? != length {
                return Err(InvalidInput.into());
            }
            file.rewind()?;
        }
        Ok(file.take(length))
    }

    pub(super) fn delete(&self, key: &Key) -> io::Result<()> {
        self.request(
            &format!("/{}", key.as_str()),
            Request::Delete,
            io::sink(),
            65536,
        )
    }

    fn page(&self, token: Option<String>) -> io::Result<Page> {
        let mut query = String::from("?");
        if let Some(token) = &token {
            query.push_str(&format!(
                "continuation-token={}&",
                percent_encoding::utf8_percent_encode(token, TOKEN)
            ));
        }
        query.push_str("list-type=2&max-keys=64");
        let mut body = Vec::new();
        self.request(&query, Request::List, &mut body, 256 * 1024)?;
        let page: Page = quick_xml::de::from_reader(body.as_slice()).map_err(|_| InvalidData)?;
        if page.entries.len() > 64
            || page.truncated != page.next.is_some()
            || (page.truncated && page.next == token)
        {
            return Err(InvalidData.into());
        }
        Ok(page)
    }

    pub(super) fn usage(&self) -> io::Result<Usage> {
        let mut usage = Usage::default();
        let mut token = None;
        loop {
            let page = self.page(token)?;
            for entry in page.entries {
                let Some(key) = Key::parse(&entry.key) else {
                    continue;
                };
                let total = match key.as_str().as_bytes()[0] {
                    b's' => &mut usage.staging,
                    b'd' => &mut usage.durable,
                    _ => &mut usage.cache,
                };
                *total = total.checked_add(entry.size).ok_or(InvalidData)?;
            }
            token = page.next;
            if token.is_none() {
                return Ok(usage);
            }
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(super) fn scan(
        &self,
        token: Option<String>,
    ) -> io::Result<(Option<super::Cursor>, Vec<String>)> {
        use time::{OffsetDateTime, format_description::well_known::Rfc3339};
        let cutoff = OffsetDateTime::now_utc() - Duration::from_secs(86400);
        let page = self.page(token)?;
        let mut keys = vec![];
        for entry in page.entries {
            if Key::parse(&entry.key).is_some()
                && OffsetDateTime::parse(&entry.modified, &Rfc3339).map_err(|_| InvalidData)?
                    < cutoff
            {
                keys.push(entry.key)
            }
        }
        Ok((page.next.map(super::Cursor::Bucket), keys))
    }
}
