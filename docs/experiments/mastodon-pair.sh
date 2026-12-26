#!/usr/bin/env bash
# Run with bash docs/experiments/mastodon-pair.sh. Exit (including Ctrl-C)
# removes the pair, its network namespace, certificates and disposable data.
set -euo pipefail
# Optional arguments replace one Mastodon instance with a Fedis test build.
# "day" adds Elk and tells the browser story of tests/day.py against that pair.
fedis=${1:-}
layout=${2:-combined}
ordinary=0
elk=
if [[ $fedis == day ]]; then
    # Follow the Elk browser drill in docs/administration.md for this checkout.
    elk=$(realpath "${2:?day needs a built Elk checkout}")
    grep -q ace6a4c43a8d13c753a4bbd72a03adecbab250dc "$elk/.output/server/chunks/nitro/nitro.mjs"
    fedis=author
    layout=combined
fi
if [[ $fedis == ordinary-reader ]]; then
    fedis=reader
    ordinary=1
fi
case "$fedis/$layout" in
    /combined|author/combined|reader/combined|author/split|reader/split) ;;
    *) echo "usage: $0 [author|reader|ordinary-reader [combined|split]] | day ELK [ENGINE...]" >&2; exit 2 ;;
esac
image=ghcr.io/mastodon/mastodon:v5.0.4@sha256:43636fa58e4a441c44ad99aa2366de73f970b01517c69f1a32f8664d9067b526
run=fedis-pair-$(openssl rand -hex 12)
echo "Pair label: fedis.pair=$run"
cleanup() {
    local ids
    ids=$(docker ps -aq --filter "label=fedis.pair=$run")
    if [[ -n $ids ]]; then
        # shellcheck disable=SC2086
        docker rm -fv $ids >/dev/null
    fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM
# Three stories at once need more than the small exchange of the other modes.
room=()
if [[ -n $elk ]]; then room=(--memory 6g --cpus 6); fi
start() {
    docker run -d --label "fedis.pair=$run" --cpus 2 "$@"
}

# All containers share only lo. Docker also shares the namespace owner's
# hosts file. No published ports, external DNS, bind mounts or host trust.
proxy=$(start --network none --memory 128m --add-host author.test:127.0.0.2 \
    --add-host reader.test:127.0.0.3 --add-host elk.test:127.0.0.4 nginx:1.30 sleep 1800)
net=container:$proxy
db=$(start --network "$net" --memory 1g "${room[@]}" -e POSTGRES_HOST_AUTH_METHOD=trust postgres:19)
docker exec -i -e FEDIS_SITE="$fedis" -e ELK="$elk" "$proxy" sh -eu <<'PROXY'
for site in author reader elk; do
    case $site in author) ip=127.0.0.2 ;; reader) ip=127.0.0.3 ;; *) ip=127.0.0.4 ;; esac
    openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=$site.test" \
        -addext "basicConstraints=CA:FALSE" -addext "subjectAltName=DNS:$site.test" -keyout "/tmp/$site.key" \
        -out "/tmp/$site.crt" 2>/dev/null
    extra=""
    if [ "$site" = "$FEDIS_SITE" ]; then
        extra="location ~ ^/(users/|@|actor|inbox) { proxy_pass http://$ip:3001; }"
    fi
    if [ "$site" = reader ] && [ -n "$FEDIS_SITE" ]; then
        # The client drops one upstream acknowledgement on this path.
        extra="location ~ /inbox$ { proxy_pass http://127.0.0.1:3002; } $extra"
    fi
    if [ -n "$ELK" ]; then
        # One listener serves everything here, also the live connection.
        extra="client_max_body_size 64m;
        location = /api/v1/streaming {
            proxy_pass http://$ip:3000;
            proxy_http_version 1.1;
            proxy_read_timeout 600s;
            proxy_set_header Host \$host;
            proxy_set_header Upgrade \$http_upgrade;
            proxy_set_header Connection upgrade;
        }"
    fi
    cat > "/etc/nginx/conf.d/$site.conf" <<CONF
server {
    listen $ip:443 ssl;
    server_name $site.test;
    ssl_certificate /tmp/$site.crt;
    ssl_certificate_key /tmp/$site.key;
    access_log off;
    proxy_set_header Host \$host;
    proxy_set_header X-Forwarded-Proto https;
    proxy_http_version 1.0;
    $extra
    location / {
        proxy_pass http://$ip:3000;
    }
}
CONF
done
rm /etc/nginx/conf.d/default.conf
sed -i "s/^worker_processes .*;/worker_processes 2;/" /etc/nginx/nginx.conf
nginx
PROXY

for ((i=0; i<60; i++)); do
    if docker exec "$db" pg_isready -qh 127.0.0.1 -U postgres; then break; fi
    sleep 0.5
done
setup() {
    local site=$1 ip=$2 port=$3 web
    docker exec "$db" createdb -h 127.0.0.1 -U postgres "$site"
    start --network "$net" --memory 256m redis:7-alpine redis-server --port "$port" >/dev/null
    web=$(start --network "$net" --memory 3g "${room[@]}" --name "$run-$site" \
        -e LOCAL_DOMAIN="$site.test" -e EMAIL_DOMAIN_ALLOWLIST="$site.test" \
        -e SMTP_DELIVERY_METHOD=test -e AUTHORIZED_FETCH=actors \
        -e DB_HOST=127.0.0.1 -e DB_NAME="$site" -e DB_USER=postgres \
        -e REDIS_HOST=127.0.0.1 -e REDIS_PORT="$port" -e BIND="$ip" \
        -e WEB_CONCURRENCY=0 -e RAILS_LOG_LEVEL=warn \
        -e ALLOWED_PRIVATE_ADDRESSES=127.0.0.2,127.0.0.3 \
        -e SSL_CERT_FILE=/tmp/pair.pem "$image" sleep 1800)
    docker exec "$proxy" cat /tmp/author.crt /tmp/reader.crt |
        docker exec -i "$web" sh -c 'cat > /tmp/pair.pem'
    docker exec -i "$web" bash -seu <<'SETUP'
umask 077
for key in SECRET_KEY_BASE ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY \
    ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY ACTIVE_RECORD_ENCRYPTION_KEY_DERIVATION_SALT; do
    value=$(openssl rand -hex 32)
    echo "export $key=$value" >> /tmp/keys
done
source /tmp/keys
bundle exec rails db:schema:load db:seed
bundle exec rails runner - <<'RUBY'
require 'socket'
raise unless Socket.getifaddrs.map(&:name).uniq == ['lo']
raise unless ActionMailer::Base.delivery_method.to_s == 'test'
domain = ENV.fetch('LOCAL_DOMAIN')
names = domain == 'author.test' ? %w[alice] : %w[bob carol]
names.each do |name|
  user = User.create!(account: Account.new(username: name, locked: name == 'alice'),
                      email: "#{name}@#{domain}", password: SecureRandom.hex,
                      agreement: true, bypass_registration_checks: true, confirmed_at: Time.current)
  user.approve!
end
puts "#{domain}: loopback only, test mail, created #{names.join(', ')}"
RUBY
SETUP
    if [[ $fedis == author ]]; then
        docker exec -i --user root "$web" sh -ec 'cat >> app/workers/activitypub/processing_worker.rb' <<'OBSERVER'

# Instrument only the disposable reader's worker. Record completion, never
# the activity body. Count the second delivery even if it is a no-op.
module PairCompletion
  def perform(actor, body, ...)
    super
    doc = JSON.parse(body)
    File.open('/tmp/completed', 'a') { |io| io.puts Digest::SHA256.hexdigest(doc.fetch('id')) }
  end
end
ActivityPub::ProcessingWorker.prepend(PairCompletion)
OBSERVER
    fi
    docker exec -d "$web" bash -c 'source /tmp/keys && exec bundle exec puma -C config/puma.rb >/tmp/puma.log 2>&1'
    docker exec -d "$web" bash -c 'source /tmp/keys && exec bundle exec sidekiq -c 4 -q default -q push -q ingress -q pull >/tmp/worker.log 2>&1'
}
if [[ $fedis != author ]]; then setup author 127.0.0.2 6379; peer=author; fi
if [[ $fedis != reader ]]; then setup reader 127.0.0.3 6380; peer=reader; fi

for site in author reader; do
    if [[ $site == "$fedis" ]]; then continue; fi
    docker exec "$run-$site" bash -ec '
        curl -fs --retry 30 --retry-connrefused --retry-delay 1 --max-time 3 \
            --cacert "$SSL_CERT_FILE" "https://$LOCAL_DOMAIN/health" | grep -qx OK'
done
resolve() {
    docker exec -i -e TARGET="$2" "$run-$1" bash -ec 'source /tmp/keys; bundle exec rails runner -' <<'RUBY'
require 'sidekiq/api'
raise unless Sidekiq::ProcessSet.new.any? { |p| (%w[default push ingress pull] - p['queues']).empty? }
target = ENV.fetch('TARGET')
account = ResolveAccountService.new.call(target, suppress_errors: false)
raise unless account&.remote? && account.acct == target
uri = URI(account.uri)
raise unless uri.origin == "https://#{account.domain}" && !uri.path.empty?
puts "#{ENV.fetch('LOCAL_DOMAIN')}: worker ready, resolved #{account.uri}"
RUBY
}
docker exec -i "$run-$peer" sh -ec 'cat > /tmp/pair-client.rb' < "$(dirname "$0")/pair-client.rb"
if [[ -z $fedis ]]; then
    resolve author bob@reader.test
    resolve reader alice@author.test

    # Pass Alice's disposable credential only through stdin to the test client.
    docker exec -i "$run-reader" sh -c 'cat > /tmp/baseline.rb' < "$(dirname "$0")/mastodon-pair.rb"
    docker exec "$run-author" bash -ec 'source /tmp/keys; bundle exec rails runner "
    user = Account.find_by!(username: :alice, domain: nil).user
    app = Doorkeeper::Application.find_by!(superapp: true)
    puts Doorkeeper::AccessToken.create!(application: app, resource_owner_id: user.id,
                                         scopes: %q[read write]).token
"' | docker exec -i "$run-reader" bash -ec 'source /tmp/keys; bundle exec rails runner /tmp/baseline.rb'
    exit
fi

web="$run-$peer"
docker exec "$db" createdb -h 127.0.0.1 -U postgres pair
more=()
if [[ -n $elk ]]; then
    more=(-e FEDIS_PAIR_WHOLE=1 -e FEDIS_ELK_ORIGIN=https://elk.test
        -e FEDIS_MEDIA_ROOT=/tmp/media -e FEDIS_PAIR_IMAGES=/tmp/images)
    docker exec "$web" mkdir -m 700 /tmp/media
    npm --prefix web run build >/dev/null
fi
docker exec "$proxy" openssl x509 -in "/tmp/$peer.crt" -outform DER |
    docker exec -i "$web" sh -ec 'cat > /tmp/peer.der'

# Use the host test binary with its own Linux dynamic loader and libraries,
# without mounting any host directories or changing the image's libraries.
binary=$(cargo test --locked --lib --no-run --message-format=json |
    jq -r 'select(.executable != null) | .executable')
libs=$(ldd "$binary" | awk '/=> \// {print $3} $1 ~ /^\// {print $1}')
docker exec "$web" mkdir /tmp/pair-libs
tar -chf - --transform='s|.*/||' -T - <<< "$libs" 2>/dev/null |
    docker exec -i "$web" tar -xf - -C /tmp/pair-libs
docker exec -i "$web" sh -ec 'cat > /tmp/pair; chmod +x /tmp/pair' < "$binary"
if [[ -n $elk ]]; then
    # Only the server itself can be the child that converts images.
    cargo build --locked --quiet
    docker exec -i "$web" sh -ec 'cat > /tmp/fedis; chmod +x /tmp/fedis' < target/debug/fedis
    docker exec -i "$web" sh -ec 'cat > /tmp/images; chmod +x /tmp/images' <<'CHILD'
#!/bin/sh
exec env -i /tmp/pair-libs/ld-linux*.so.* --library-path /tmp/pair-libs /tmp/fedis "$@"
CHILD
fi
docker exec "$web" sh -ec 'umask 077; openssl rand -hex 32 > /tmp/actor-key'
launch() {
    docker exec -d "${more[@]}" -e FEDIS_PAIR_ORDINARY="$ordinary" -e FEDIS_PAIR_ROLE="$1" -e FEDIS_PAIR_SITE="$fedis" "$web" bash -ec '
        umask 077
        export FEDIS_ACTOR_KEY=$(cat /tmp/actor-key)
        cmd=(/tmp/pair-libs/ld-linux*.so.* --library-path /tmp/pair-libs /tmp/pair
             --ignored --nocapture --exact outbound::tests::pair::mixed_peer)
        exec >"/tmp/fedis-$FEDIS_PAIR_ROLE.log" 2>&1
        # The test client kills the worker once during the replay scenario.
        "${cmd[@]}" || [[ $? == 137 && $FEDIS_PAIR_ROLE != api ]]
        export FEDIS_PAIR_RESUME=1
        exec "${cmd[@]}"'
}
if [[ $layout == combined ]]; then launch combined; else launch api; fi
for ((i=0; i<60; i++)); do
    if docker exec "$web" test -f /tmp/ready; then break; fi
    sleep 0.5
done
docker exec "$web" test -f /tmp/ready || { echo "Fedis startup or discovery failed" >&2; exit 1; }
if [[ $layout == split ]]; then launch worker; fi
if [[ $peer == reader ]]; then resolve reader alice@author.test; else resolve author bob@reader.test; fi
if [[ -n $elk ]]; then
    # Browsers sign in with a token of the fixture, so Elk's server needs no Fedis.
    app=$(start --network "$net" --memory 1g --user "$(id -u):$(id -g)" -v "$elk/.output:/elk:ro" \
        -e HOST=127.0.0.4 -e PORT=3000 -e NUXT_PUBLIC_DEFAULT_SERVER=author.test \
        -e NUXT_STORAGE_FS_BASE=/tmp/elk node:24-bookworm node /elk/server/index.mjs)
    docker exec "$app" curl -fs --retry 30 --retry-connrefused --retry-delay 1 http://127.0.0.4:3000/ >/dev/null
    story=(uv run --with playwright "$(dirname "$0")/../../tests/day.py" "$proxy" "$db" "$web")
    shift 2
    if (($# == 0)); then set -- chromium firefox webkit; fi
    running=()
    for engine; do "${story[@]}" "$engine" & running+=($!); done
    failed=0
    for one in "${running[@]}"; do wait "$one" || failed=1; done
    exit "$failed"
fi
docker exec -i "$web" sh -ec 'cat > /tmp/peer.rb' < "$(dirname "$0")/fedis-pair.rb"
docker exec -e FEDIS_PAIR_ORDINARY="$ordinary" "$web" bash -ec 'source /tmp/keys; bundle exec rails runner /tmp/peer.rb'
