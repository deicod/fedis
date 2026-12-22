# Runs inside reader.test with the Rails environment loaded.
require_relative 'pair-client'

ALICE = STDIN.read.strip
BOB = credential('bob')
CAROL = credential('carol')
alice = Account.find_by!(username: 'alice', domain: 'author.test')
raise unless alice.locked?
bob = measure('Follow request') do
  relation = api(BOB, "accounts/#{alice.id}/follow", :Post)
  raise unless relation.fetch('requested') && !relation.fetch('following')
  -> { api(ALICE, 'follow_requests').find { |a| a.fetch('acct') == 'bob@reader.test' } }
end
measure('Approval') do
  approved = api(ALICE, "follow_requests/#{bob.fetch('id')}/authorize", :Post)
  raise unless approved.fetch('followed_by')
  -> { api(BOB, "accounts/relationships?id[]=#{alice.id}").first.fetch('following') }
end

first, second = Array.new(2) { SecureRandom.hex }
post = nil
id = measure('Create') do
  post = api(ALICE, 'statuses', :Post, { visibility: 'private', status: first })
  lambda do
    api(BOB, 'timelines/home').find { |s| s.fetch('uri') == post.fetch('uri') }&.fetch('id')
  end
end
uri = post.fetch('uri')
check_views(id, uri, [first])
source = "statuses/#{post.fetch('id')}"
measure('Edit') do
  api(ALICE, source, :Put, { status: second })
  -> { api(BOB, "statuses/#{id}").fetch('content').include?(second) }
end
check_views(id, uri, [first, second])
measure('Delete') do
  api(ALICE, source, :Delete)
  -> { Status.uncached { !Status.exists?(id: id) } }
end
check_views(id, uri, [])
