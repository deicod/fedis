#!/usr/bin/env bash
# Show local images of a Fedis release image to Mastodon v5.0.4.
# Usage: docs/experiments/mastodon-image.sh IMAGE
# Everything shares one loopback and disappears on exit.
set -euo pipefail
fedis=${1:?usage: mastodon-image.sh IMAGE}
mastodon=ghcr.io/mastodon/mastodon:v5.0.4@sha256:43636fa58e4a441c44ad99aa2366de73f970b01517c69f1a32f8664d9067b526
label=fedis.image=$(openssl rand -hex 12)
cleanup() {
    docker ps -aq --filter "label=$label" | xargs -r docker rm -fv >/dev/null
}
trap cleanup EXIT
trap 'exit 130' INT TERM
start() {
    docker run -d --label "$label" --cpus 4 "$@"
}
db=$(start --network none --memory 1g --add-host author.test:127.0.0.2 \
    -e POSTGRES_HOST_AUTH_METHOD=trust -e POSTGRES_DB=author postgres:19)
net=container:$db
start --network "$net" --memory 256m redis:7-alpine >/dev/null
proxy=$(start --network "$net" --memory 128m nginx:1.30 sleep 900)
docker exec -i "$proxy" sh -eu <<'PROXY'
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=author.test" \
    -addext "basicConstraints=CA:FALSE" -addext "subjectAltName=DNS:author.test" \
    -keyout /tmp/author.key -out /tmp/author.crt 2>/dev/null
cat > /etc/nginx/conf.d/default.conf <<'CONF'
server {
    listen 127.0.0.2:443 ssl;
    ssl_certificate /tmp/author.crt;
    ssl_certificate_key /tmp/author.key;
    client_max_body_size 9m;
    proxy_set_header Host $host;
    location / { proxy_pass http://127.0.0.2:8080; }
}
CONF
sed -i "s/^worker_processes .*;/worker_processes 1;/" /etc/nginx/nginx.conf
nginx 2>/dev/null
PROXY
for ((i=0; i<60; i++)); do
    if docker exec "$db" pg_isready -qh 127.0.0.1 -U postgres; then break; fi
    sleep 0.5
done
sql() { docker exec -i "$db" psql -XqAt -h 127.0.0.1 -U postgres -v ON_ERROR_STOP=1 "$@" author; }
docker exec "$db" createdb -h 127.0.0.1 -U postgres reader
sql <<'SQL'
CREATE ROLE fedis_migrator LOGIN;
CREATE ROLE fedis_runtime LOGIN;
CREATE ROLE fedis_operator NOLOGIN;
CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;
SQL
server=(--network "$net" --memory 2g -e FEDIS_DOMAIN=author.test)
docker run --rm "${server[@]}" -e DATABASE_URL=postgres://fedis_migrator:unused@127.0.0.1/author "$fedis" migrate
start "${server[@]}" -e DATABASE_URL=postgres://fedis_runtime:unused@127.0.0.1/author \
    -e FEDIS_ACTOR_KEY="$(openssl rand -hex 32)" -e FEDIS_MEDIA_ROOT=/tmp/media \
    -e FEDIS_AUTHORIZED_FETCH=none -e FEDIS_LISTEN_ADDR=127.0.0.2:8080 --entrypoint sh "$fedis" \
    -ec 'install -d -m 700 /tmp/media; fedis worker & exec fedis serve' >/dev/null

reader=$(start --network "$net" --memory 3g \
    -e LOCAL_DOMAIN=peer.test -e SMTP_DELIVERY_METHOD=test -e RAILS_LOG_LEVEL=warn \
    -e DB_HOST=127.0.0.1 -e DB_NAME=reader -e DB_USER=postgres -e REDIS_HOST=127.0.0.1 \
    -e ALLOWED_PRIVATE_ADDRESSES=127.0.0.2 -e SSL_CERT_FILE=/tmp/author.crt "$mastodon" sleep 900)
docker exec "$proxy" cat /tmp/author.crt | docker exec -i "$reader" sh -c 'cat > /tmp/author.crt'
docker exec "$reader" curl -fsS --retry 30 --retry-all-errors --retry-delay 1 \
    --cacert /tmp/author.crt -H 'Content-Type: application/json' -o /dev/null \
    -d '{"client_name":"demo","redirect_uris":"https://a.test/end","scopes":"read write"}' \
    https://author.test/api/v1/apps
token=$(openssl rand -hex 32)
sql -v token="$token" <<'SQL'
SELECT fedis.provision_owner('alice@author.test','alice',sha256('alice'));
UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
    SELECT sha256(:'token'::bytea),sha256('code'),m.id,a.id,a.grant_generation,'https://a.test/end',ARRAY['read','write']
    FROM fedis.account_memberships m, fedis.oauth_applications a WHERE a.id>0;
SQL
docker exec -i "$reader" sh -c 'cat > /tmp/check.rb' <<'RUBY'
require 'socket'
raise unless Socket.getifaddrs.map(&:name).uniq == ['lo']
TOKEN = $stdin.read.strip
SITE = Net::HTTP.start('author.test', 443, nil, use_ssl: true, ca_file: ENV.fetch('SSL_CERT_FILE'))
def call(kind, path, form = nil, headers = { 'Authorization' => "Bearer #{TOKEN}" })
  request = Net::HTTP.const_get(kind).new(path, headers)
  request.set_form(form, 'multipart/form-data') if form.is_a?(Array)
  request.set_form_data(form) if form.is_a?(Hash)
  SITE.request(request).tap { |r| raise "#{path}: #{r.code} #{r.body}" unless r.is_a?(Net::HTTPSuccess) }
end
def upload(name, bytes, field, type)
  [field, StringIO.new(bytes), { filename: name, content_type: type }]
end
photo = Vips::Image.perlin(1600, 1200, cell_size: 200).cast(:uchar).bandjoin([90, 140]).copy(interpretation: :srgb)
clear = Vips::Image.black(900, 600).bandjoin([90, 140, 60]).copy(interpretation: :srgb).cast(:uchar)
jpeg = photo.jpegsave_buffer(Q: 85)
png = clear.pngsave_buffer
avatar = photo.crop(0, 0, 400, 400).jpegsave_buffer(Q: 85)
call(:Patch, '/api/v1/accounts/update_credentials', [upload('a.jpg', avatar, 'avatar', 'image/jpeg')])
ids = [['a.jpg', jpeg, 'file', 'image/jpeg'], ['b.png', png, 'file', 'image/png']].map do |file|
  id = JSON.parse(call(:Post, '/api/v2/media', [upload(*file)]).body).fetch('id')
  20.times { break if call(:Get, "/api/v1/media/#{id}").code == '200' || !sleep(0.5) }
  id
end
form = { 'status' => 'two images', 'visibility' => 'public', 'media_ids[]' => ids }
uri = JSON.parse(call(:Post, '/api/v1/statuses', form).body).fetch('uri')
note, actor = [uri, 'https://author.test/users/alice'].map do |target|
  call(:Get, URI(target).path, nil, 'Accept' => 'application/activity+json').body
end
puts "Announced: #{JSON.parse(note)['attachment'].map { |a| [a['mediaType'], a.dig('icon', 'mediaType')] }}, " \
     "avatar #{JSON.parse(actor).dig('icon', 'mediaType')}"
account = ActivityPub::ProcessAccountService.new.call(JSON.parse(actor), suppress_errors: false)
status = ActivityPub::FetchRemoteStatusService.new.call(uri, prefetched_body: note)
raise 'No avatar' unless account.reload.avatar_content_type == 'image/jpeg'
view = JSON.parse(ActiveModelSerializers::SerializableResource.new(
  status.reload, serializer: REST::StatusSerializer, scope: nil, scope_name: :current_user
).to_json)
status.ordered_media_attachments.zip(view.fetch('media_attachments'), %w[image/jpeg image/png]).each do |media, shown, type|
  raise "Not shown: #{shown}" unless shown['type'] == 'image' && shown['url'].start_with?('https://peer.test/')
  raise "Stored as #{media.file_content_type}" unless media.file_content_type == type
  files = %i[original small].map { |style| Vips::Image.new_from_file(media.file.path(style)) }
  files.each(&:avg) # Decode every pixel.
  puts "Mastodon shows #{type}: #{files.map { |f| "#{f.width}x#{f.height}, alpha #{f.has_alpha?}" }.join(' and ')}, " \
       "thumbnail #{media.thumbnail_content_type}"
end
RUBY
docker exec "$reader" bash -ec '
    for key in SECRET_KEY_BASE ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY \
        ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY ACTIVE_RECORD_ENCRYPTION_KEY_DERIVATION_SALT; do
        echo "export $key=$(openssl rand -hex 32)" >> /tmp/keys
    done
    source /tmp/keys
    bundle exec rails db:schema:load db:seed >/dev/null'
docker exec -i "$reader" bash -ec 'source /tmp/keys; bundle exec rails runner /tmp/check.rb' <<< "$token"
