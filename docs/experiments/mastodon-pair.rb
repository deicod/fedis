# Runs inside reader.test with the Rails environment loaded.
require 'net/http'

def credential(name)
  user = Account.find_by!(username: name, domain: nil).user
  Doorkeeper::AccessToken.create!(application: Doorkeeper::Application.find_by!(superapp: true),
                                 resource_owner_id: user.id, scopes: 'read write').token
end

def api(token, path, verb = :Get, form = nil, expected: 200)
  host = token == ALICE ? 'author.test' : 'reader.test'
  http = Net::HTTP.new(host, 443, nil)
  http.use_ssl = true
  http.ca_file = ENV.fetch('SSL_CERT_FILE')
  http.open_timeout = http.read_timeout = 5
  req = Net::HTTP.const_get(verb).new("/api/v1/#{path}")
  req['Authorization'] = "Bearer #{token}"
  req.set_form_data(form) if form
  res = http.request(req)
  raise "#{host} #{verb} #{path}: expected #{expected}, got #{res.code}" unless res.code.to_i == expected
  body = JSON.parse(res.body)
  if expected == 404
    raise 'Unexpected denial body' unless body.keys == ['error'] && body['error'].is_a?(String)
  end
  body
end

def measure(event)
  start = Process.clock_gettime(Process::CLOCK_MONOTONIC)
  poll = yield
  loop do
    result = poll.call
    elapsed = Process.clock_gettime(Process::CLOCK_MONOTONIC) - start
    raise "#{event} timed out" if elapsed > 30
    if result
      puts format('%s observed after %.3f s', event, elapsed)
      return result
    end
    sleep 0.2
  end
end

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

def check_views(id, uri, versions)
  path = "statuses/#{id}"
  [BOB, CAROL].each do |viewer|
    visible = viewer == BOB && !versions.empty?
    home = api(viewer, 'timelines/home')
    matches = home.select { |s| s.fetch('uri') == uri }
    raise 'Unexpected home timeline' unless matches.size == (visible ? 1 : 0)
    expected = visible ? 200 : 404
    post = api(viewer, path, expected:)
    history = api(viewer, "#{path}/history", expected:)
    next unless visible

    [post, matches.first].each do |s|
      raise unless s.fetch_values('id', 'uri', 'visibility') == [id, uri, 'private']
      raise unless s.fetch('content').include?(versions.last)
      raise unless s.fetch('edited_at').nil? == (versions.size == 1)
    end
    raise 'Unexpected history length' unless history.size == versions.size
    history.zip(versions).each { |h, v| raise unless h.fetch('content').include?(v) }
  end
  puts "Both home timelines, direct reads and histories checked (Bob versions: #{versions.size})"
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
