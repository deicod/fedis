#!/usr/bin/env bash
# Observe the reference release only. All three containers share an isolated
# loopback interface. No host ports, external mail, real accounts or host mounts.
set -euo pipefail
mode=${1:-actors}
case "$mode" in
    actors|none) ;;
    *) echo "Usage: bash $0 [actors|none]" >&2; exit 2 ;;
esac
cache=''
web=''
image=ghcr.io/mastodon/mastodon:v5.0.4@sha256:43636fa58e4a441c44ad99aa2366de73f970b01517c69f1a32f8664d9067b526

db=$(docker run --rm -d --network none --cpus 2 --memory 1g \
    -e POSTGRES_DB=mastodon -e POSTGRES_HOST_AUTH_METHOD=trust postgres:19)
cleanup() {
    for id in "$web" "$cache" "$db"; do
        if [[ -n $id ]]; then docker rm -fv "$id" >/dev/null; fi
    done
}
trap cleanup EXIT
cache=$(docker run --rm -d --network "container:$db" --memory 256m redis:7-alpine)
web=$(docker run --rm -d --network "container:$db" --cpus 3 --memory 3g "$image" sleep 300)
for ((i=0; i<60; i++)); do
    if docker exec "$db" pg_isready -qh 127.0.0.1 -U postgres -d mastodon; then break; fi
    sleep 0.5
done
docker exec "$db" pg_isready -h 127.0.0.1 -U postgres -d mastodon
docker exec "$cache" redis-cli ping

docker exec -i -e AUTHORIZED_FETCH="$mode" "$web" bash -seu <<'CONTAINER'
set -o pipefail
export LOCAL_DOMAIN=reference.test DB_HOST=127.0.0.1 DB_USER=postgres DB_NAME=mastodon
# Synthetic addresses have no public DNS records.
export EMAIL_DOMAIN_ALLOWLIST=reference.test
export REDIS_HOST=127.0.0.1 WEB_CONCURRENCY=0 RAILS_LOG_LEVEL=warn
for key in SECRET_KEY_BASE ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY \
    ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY ACTIVE_RECORD_ENCRYPTION_KEY_DERIVATION_SALT; do
    value=$(openssl rand -hex 32)
    export "$key=$value"
done
bundle exec rails db:schema:load db:seed
bundle exec puma -C config/puma.rb >/tmp/puma.log 2>&1 &
for ((i=0; i<90; i++)); do
    if curl -fsS --max-time 1 http://127.0.0.1:3000/health >/dev/null 2>&1; then break; fi
    sleep 0.5
done
status=$(curl -sS --max-time 2 -o /tmp/health -w '%{http_code}' http://127.0.0.1:3000/health)
[[ $status == 200 && $(cat /tmp/health) == OK ]] || { tail /tmp/puma.log; exit 1; }

bundle exec rails runner - <<'RUBY'
require 'net/http'

def api(verb, path, token: nil, form: nil, expected: 200, key: nil, type: 'application/json')
  http = Net::HTTP.new('127.0.0.1', 3000, nil)
  http.read_timeout = 10
  req = Net::HTTP.const_get(verb.capitalize).new(path)
  req['Host'] = 'reference.test'
  req['X-Forwarded-Proto'] = 'https'
  req['Accept'] = type
  req['Authorization'] = "Bearer #{token}" if token
  req['Idempotency-Key'] = key if key
  req.set_form_data(form) if form
  res = http.request(req)
  raise "#{verb} #{path} expected #{expected}, got #{res.code}" unless res.code.to_i == expected
  response_type = expected >= 400 ? 'application/json' : type
  raise "#{path} returned #{res.content_type}, expected #{response_type}" unless res.content_type == response_type
  body = JSON.parse(res.body)
  raise "Missing error for #{path}" if expected >= 400 && !body['error'].is_a?(String)
  raise "Private content returned for #{path}" if expected == 404 && res.body.match?(/(first|second) version/)
  body
end

instance = api('GET', '/api/v2/instance')
raise unless instance.values_at('domain', 'version') == ['reference.test', '5.0.4']
raise unless instance.fetch('title').is_a?(String) && !instance.fetch('title').empty?
raise unless instance.fetch('configuration').is_a?(Hash)
raise unless [true, false].include?(instance.fetch('registrations').fetch('enabled'))
raise unless instance.dig('api_versions', 'mastodon') == 12
puts 'Health returned 200 OK, instance includes a title, configuration and registration policy'
meta = api('GET', '/.well-known/oauth-authorization-server')
raise unless meta.fetch('app_registration_endpoint') == 'https://reference.test/api/v1/apps'
raise unless meta.fetch('code_challenge_methods_supported') == ['S256']
puts 'Mastodon 5.0.4, API level 12, OAuth app registration and S256 advertised'

app = api('POST', '/api/v1/apps', form: { client_name: 'Example', scopes: 'read write',
                                        redirect_uris: 'https://client.test/callback' })
metadata = { 'id' => app.fetch('id'), 'name' => 'Example', 'website' => nil,
             'scopes' => %w[read write], 'redirect_uri' => 'https://client.test/callback',
             'redirect_uris' => ['https://client.test/callback'] }
raise unless app['id'].is_a?(String) && app['client_secret_expires_at'] == 0
raise unless app.except('client_id', 'client_secret', 'client_secret_expires_at') == metadata
auth = { client_id: app.fetch('client_id'), client_secret: app.fetch('client_secret') }
bearer = api('POST', '/oauth/token', form: auth.merge(grant_type: 'client_credentials', scope: 'read'))
raise unless bearer.keys.sort == %w[access_token created_at scope token_type]
raise unless bearer.values_at('token_type', 'scope') == ['Bearer', 'read'] && bearer['created_at'].is_a?(Integer)
token = bearer.fetch('access_token')
verify = '/api/v1/apps/verify_credentials'
info = api('GET', verify, token:)
raise unless info == metadata
api('GET', '/api/v1/accounts/verify_credentials', token:, expected: 422)
2.times do
  raise unless api('POST', '/oauth/revoke', form: auth.merge(token:)) == {}
  api('GET', verify, token:, expected: 401)
end
puts 'App token verified, user credentials denied (422), two revocations (200), token rejected (401)'

# Fixture setup only. No browser login or authorization code flow is tested.
def member(name, locked: false)
  user = User.create!(account: Account.new(username: name, locked:), email: "#{name}@reference.test",
                      password: SecureRandom.hex, agreement: true, bypass_registration_checks: true,
                      confirmed_at: Time.current)
  user.approve!
  app = Doorkeeper::Application.find_by!(superapp: true)
  token = Doorkeeper::AccessToken.create!(application: app, resource_owner_id: user.id,
                                         scopes: 'read write').token
  [user.account_id.to_s, token]
end
alice_id, alice = member('alice', locked: true)
bob_id, bob = member('bob')
_, carol = member('carol')

raise unless api('GET', '/api/v1/announcements', token: alice) == []
raise unless api('GET', '/api/v2/filters', token: alice) == []
puts 'Announcements and content filters returned empty arrays for a user with read and write'

acct = 'acct:alice@reference.test'
finger = api('GET', "/.well-known/webfinger?resource=#{URI.encode_www_form_component(acct)}",
             type: 'application/jrd+json')
raise unless finger.fetch('subject') == acct
link = finger.fetch('links').find { |v| v['rel'] == 'self' && v['type'] == 'application/activity+json' }
uri = URI(link.fetch('href'))
raise unless uri.origin == 'https://reference.test'
if ENV.fetch('AUTHORIZED_FETCH') == 'actors'
  api('GET', uri.request_uri, type: 'application/activity+json', expected: 401)
  puts "Unsigned request to WebFinger target #{uri.path} denied (401)"
else
  actor = api('GET', uri.request_uri, type: 'application/activity+json')
  raise unless link.fetch('href') == actor.fetch('id') && actor.fetch('manuallyApprovesFollowers')
  puts "WebFinger self link matches the locked ActivityPub actor at #{uri.path}"
end

relation = api('POST', "/api/v1/accounts/#{alice_id}/follow", token: bob)
raise unless relation.fetch('requested') && !relation.fetch('following')
publish = { token: alice, form: { visibility: 'private', status: 'first version' }, key: 'repeat' }
post = api('POST', '/api/v1/statuses', **publish)
id = post.fetch('id')
raise unless id.match?(/\A[0-9]+\z/) && post.fetch('visibility') == 'private'
identity = %w[id uri url created_at visibility]
original = post.fetch_values(*identity)
raise unless post.fetch('edited_at').nil?
raise unless api('POST', '/api/v1/statuses', **publish).fetch_values(*identity) == original
puts "Publish fields #{post.keys.sort.join(' ')}"
path = "/api/v1/statuses/#{id}"
[bob, carol, nil].each { |viewer| api('GET', path, token: viewer, expected: 404) }
approved = api('POST', "/api/v1/follow_requests/#{bob_id}/authorize", token: alice)
raise unless approved.fetch('followed_by') && !approved.fetch('requested_by')
before = api('GET', path, token: bob)
raise unless before.fetch_values(*identity) == original && before.fetch('content') == '<p>first version</p>'
puts "Lookup fields #{before.keys.sort.join(' ')}"
api('GET', path, token: carol, expected: 404)
puts 'Private publish retried with same ID, pending follower denied, approved follower admitted'

edit = api('PUT', path, token: alice, form: { status: 'second version' })
after = api('GET', path, token: bob)
[edit, after].each do |status|
  raise unless status.fetch_values(*identity) == original && status.fetch('content') == '<p>second version</p>'
  raise unless status.fetch('edited_at').is_a?(String)
end
puts "Edit fields #{edit.keys.sort.join(' ')}"
history = api('GET', "#{path}/history", token: bob)
raise unless history.size == 2 && history.first.fetch('content').include?('first version')
raise unless history.last.fetch('content').include?('second version')
api('GET', "#{path}/history", token: carol, expected: 404)
puts "History item fields #{history.first.keys.sort.join(' ')}"
withdrawn = api('POST', "/api/v1/accounts/#{alice_id}/unfollow", token: bob)
raise if withdrawn.fetch('following') || withdrawn.fetch('requested')
api('GET', path, token: bob, expected: 404)
api('GET', "#{path}/history", token: bob, expected: 404)
deleted = api('DELETE', path, token: alice)
raise unless deleted.fetch('id') == id
puts "Delete fields #{deleted.keys.sort.join(' ')}"
api('GET', path, token: alice, expected: 404)
api('GET', "#{path}/history", token: alice, expected: 404)
puts 'Two revisions, history private, access lost on unfollow, author gets 404 after delete'
RUBY
CONTAINER
