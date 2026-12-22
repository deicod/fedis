#!/usr/bin/env bash
# The followers_create Rust test provides captured post activities.
# profile_updates supplies two captured actor Updates instead.
set -euo pipefail
image=ghcr.io/mastodon/mastodon:v5.0.4@sha256:43636fa58e4a441c44ad99aa2366de73f970b01517c69f1a32f8664d9067b526
label=fedis.create=$(openssl rand -hex 12)
cleanup() {
    docker ps -aq --filter "label=$label" | xargs -r docker rm -fv >/dev/null
}
trap cleanup EXIT
trap 'exit 130' INT TERM
start() {
    docker run -d --label "$label" --cpus 2 "$@"
}
db=$(start --network none --memory 1g -e POSTGRES_HOST_AUTH_METHOD=trust -e POSTGRES_DB=reader postgres:19)
net=container:$db
start --network "$net" --memory 256m redis:7-alpine >/dev/null
reader=$(start --network "$net" --memory 3g \
    -e LOCAL_DOMAIN=peer.test -e EMAIL_DOMAIN_ALLOWLIST=peer.test -e SMTP_DELIVERY_METHOD=test \
    -e DB_HOST=127.0.0.1 -e DB_NAME=reader -e DB_USER=postgres -e REDIS_HOST=127.0.0.1 \
    -e RAILS_LOG_LEVEL=warn "$image" sleep 600)
if [[ ${1:-} == publish ]]; then
    docker exec "$reader" touch /tmp/publish
else
    docker exec -i "$reader" sh -c 'cat > /tmp/activities'
    if [[ ${1:-} == suspension ]]; then docker exec "$reader" touch /tmp/suspension; fi
fi
for ((i=0; i<60; i++)); do
    if docker exec "$db" pg_isready -qh 127.0.0.1 -U postgres; then break; fi
    sleep 0.5
done
docker exec -i "$reader" bash -seu <<'SETUP'
for key in SECRET_KEY_BASE ACTIVE_RECORD_ENCRYPTION_PRIMARY_KEY \
    ACTIVE_RECORD_ENCRYPTION_DETERMINISTIC_KEY ACTIVE_RECORD_ENCRYPTION_KEY_DERIVATION_SALT; do
    export "$key=$(openssl rand -hex 32)"
done
bundle exec rails db:schema:load db:seed
bundle exec rails runner - <<'RUBY'
require 'sidekiq/api'
require 'socket'
raise unless Socket.getifaddrs.map(&:name).uniq == ['lo']
raise unless ActionMailer::Base.delivery_method.to_s == 'test'
def local_account(name)
  user = User.create!(account: Account.new(username: name), email: "#{name}@peer.test",
                      password: SecureRandom.hex, agreement: true,
                      bypass_registration_checks: true, confirmed_at: Time.current, current_sign_in_at: Time.current)
  user.approve!
  user.account
end
if File.exist?('/tmp/publish')
  alice = local_account('alice')
  alice.update!(locked: true)
  uri = 'https://one.test/users/bob'
  bob = Account.create!(username: 'bob', domain: 'one.test', protocol: :activitypub,
                        uri: uri, inbox_url: "#{uri}/inbox")
  FollowRequest.create!(account: bob, target_account: alice, uri: 'https://one.test/f/1').authorize!
  raise unless bob.following?(alice)
  post = Status.create!(account: alice, text: 'a < b', visibility: :private)
  MediaAttachment.create!(account: alice, status: post, description: 'blue sky',
                          file_file_name: 'sky.png', file_content_type: 'image/png', file_file_size: 80)
  post.reload
  puts ActiveModelSerializers::SerializableResource.new(post, serializer: ActivityPub::CreateNoteSerializer,
                                                       adapter: ActivityPub::Adapter).to_json
  exit
end
bob, carol = %w[bob carol].map { |name| local_account(name) }
uri = 'https://local.test/users/alice'
alice = Account.create!(username: 'alice', domain: 'local.test', protocol: :activitypub,
                        locked: true, uri: uri, inbox_url: "#{uri}/inbox", followers_url: "#{uri}/followers")
if File.exist?('/tmp/suspension')
  suspend, restore = File.readlines('/tmp/activities')
  worker = ActivityPub::ProcessingWorker.new
  worker.perform(alice.id, suspend, bob.id)
  raise unless alice.reload.suspended? && alice.suspension_origin_remote?
  worker.perform(alice.id, restore, bob.id)
  raise if alice.reload.suspended?
  puts 'Mastodon applied remote suspension and reinstatement'
  exit
end
FollowRequest.create!(account: bob, target_account: alice, uri: 'https://peer.test/f/1')
accept, create, deletion = File.readlines('/tmp/activities')
worker = ActivityPub::ProcessingWorker.new
worker.perform(alice.id, accept, bob.id)
raise unless bob.reload.following?(alice)
2.times { worker.perform(alice.id, create) }
post = Status.where(uri: JSON.parse(create).dig('object', 'id')).sole
raise unless post.private_visibility? && post.account == alice && post.text == '<p>a &lt; b</p>'
file = post.media_attachments.sole
raise unless file.remote_url == 'https://local.test/media/1/1/full' && file.description == 'cloud'
# Process exactly the distribution and feed jobs enqueued for the imported Note.
[DistributionWorker, FeedInsertWorker].each do |klass|
  Sidekiq::Queue.new(klass.get_sidekiq_options['queue']).each do |job|
    klass.new.perform(*job.args) if job.klass == klass.name && job.args.first == post.id
  end
end
raise unless HomeFeed.new(bob).get(20).to_a == [post] && StatusPolicy.new(bob, post).show?
raise unless HomeFeed.new(carol).get(20).empty? && !StatusPolicy.new(carol, post).show?
puts 'Mastodon reader verified a single private post for Bob and no access for Carol'
worker.perform(alice.id, deletion)
raise if Status.exists?(uri: post.uri) || HomeFeed.new(bob).get(20).any?
raise unless Tombstone.exists?(uri: post.uri, account: alice)
RUBY
SETUP
