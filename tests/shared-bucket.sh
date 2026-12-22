#!/usr/bin/env bash
set -eu
MINIO_ROOT_PASSWORD=$(openssl rand -hex 24)
export MINIO_ROOT_USER=fedistest MINIO_ROOT_PASSWORD
id=$(docker run --rm -d -e MINIO_ROOT_USER -e MINIO_ROOT_PASSWORD -p 127.0.0.1::9000 quay.io/minio/minio:RELEASE.2025-09-07T16-13-09Z server /data)
trap 'docker stop "$id" >/dev/null' EXIT
FEDIS_TEST_ENDPOINT=http://$(docker port "$id" 9000/tcp)
export FEDIS_TEST_ENDPOINT
curl --noproxy "*" -fsS --retry 8 --retry-all-errors "$FEDIS_TEST_ENDPOINT/minio/health/ready"
printf 'user = "%s:%s"\n' "$MINIO_ROOT_USER" "$MINIO_ROOT_PASSWORD" | curl --noproxy "*" -fsS -K - --aws-sigv4 aws:amz:us-east-1:s3 -X PUT "$FEDIS_TEST_ENDPOINT/fedis-test"
cargo test --locked --lib shared_bucket -- --ignored
