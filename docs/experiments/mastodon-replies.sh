#!/usr/bin/env bash
# Ask the reference which replies it keeps among the posts of a profile. The
# containers share an isolated loopback. No host ports, mail or real accounts.
set -euo pipefail
image=ghcr.io/mastodon/mastodon:v5.0.4@sha256:43636fa58e4a441c44ad99aa2366de73f970b01517c69f1a32f8664d9067b526
label=fedis.replies=$(openssl rand -hex 12)
cleanup() {
    docker ps -aq --filter "label=$label" | xargs -r docker rm -fv >/dev/null
}
trap cleanup EXIT
start() {
    docker run -d --label "$label" "$@"
}
db=$(start --network none --cpus 2 --memory 1g \
    -e POSTGRES_HOST_AUTH_METHOD=trust -e POSTGRES_DB=reader postgres:19)
net=container:$db
start --network "$net" --memory 256m redis:7-alpine >/dev/null
reader=$(start --network "$net" --cpus 3 --memory 3g \
    -e LOCAL_DOMAIN=peer.test -e EMAIL_DOMAIN_ALLOWLIST=peer.test -e SMTP_DELIVERY_METHOD=test \
    -e DB_HOST=127.0.0.1 -e DB_NAME=reader -e DB_USER=postgres -e REDIS_HOST=127.0.0.1 \
    -e RAILS_LOG_LEVEL=warn "$image" sleep 300)
for ((i=0; i<60; i++)); do
    if docker exec "$db" pg_isready -qh 127.0.0.1 -U postgres; then break; fi
    sleep 0.5
done
docker exec -i "$reader" bash -seu <<'SETUP'
for key in SECRET_KEY_BASE ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY \
    ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY ACTIVE_RECORD_ENCRYPTION_KEY_DERIVATION_SALT; do
    export "$key=$(openssl rand -hex 32)"
done
bundle exec rails db:schema:load db:seed >/dev/null
bundle exec rails runner - <<'RUBY'
def account(name)
  user = User.create!(account: Account.new(username: name), email: "#{name}@peer.test",
                      password: SecureRandom.hex, agreement: true,
                      bypass_registration_checks: true, confirmed_at: Time.current)
  user.approve!
  user.account
end
alex = account('alex')
sam = account('sam')
post = lambda do |who, text, parent = nil, **more|
  Status.create!(account: who, text: text, thread: parent, visibility: :public, **more)
end
root = post.(alex, 'root')
second = post.(alex, 'second', root)
third = post.(alex, 'third', second)
theirs = post.(sam, 'theirs')
answer = post.(alex, 'answer', theirs)
post.(alex, 'after answer', answer)
back = post.(sam, 'back', root)
inner = post.(alex, 'below back', back)
post.(alex, 'after below back', inner)
gone = post.(alex, 'gone')
post.(alex, 'after gone', gone)
lost = post.(sam, 'lost')
post.(alex, 'after lost', lost)
early = post.(alex, 'gone answer', theirs)
post.(alex, 'after gone answer', early)
post.(alex, 'unknown parent', nil, reply: true)
boost = Status.create!(account: alex, reblog: theirs)
post.(alex, 'after boost', boost)
[gone, lost, early].each { |status| status.reload.destroy! }
file = MediaAttachment.create!(account: alex, status: third, type: :image, file_file_name: 'a.png',
                               file_content_type: 'image/png', file_file_size: 80)
third.update!(ordered_media_attachment_ids: [file.id])

[nil, sam].each do |reader|
  show = lambda do |params|
    AccountStatusesFilter.new(alex, reader, params).results.reorder(id: :asc)
                         .map { |status| status.reblog? ? 'boost' : status.text }
  end
  posts = show.({ exclude_replies: '1' })
  raise posts.inspect unless posts == ['root', 'second', 'third', 'after gone', 'boost']
  raise unless show.({}).size == 13
  raise unless show.({ only_media: '1' }) == ['third']
  puts "#{reader&.username || 'visitor'} sees #{posts.join(', ')} without replies"
end
RUBY
SETUP
