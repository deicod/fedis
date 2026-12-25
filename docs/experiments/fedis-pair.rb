# Runs inside the sole Mastodon peer with its Rails environment loaded.
require_relative 'pair-client'
require 'socket'

FEDIS_READER = ENV.fetch('LOCAL_DOMAIN') == 'author.test'
ORDINARY = ENV.fetch('FEDIS_PAIR_ORDINARY', '0') == '1'
DB = PG.connect(host: '127.0.0.1', user: 'postgres', dbname: 'pair')
ALICE = FEDIS_READER ? credential('alice') : File.read('/tmp/alice.token')
BOB = FEDIS_READER ? File.read('/tmp/bob.token') : credential('bob')
CAROL = FEDIS_READER ? File.read('/tmp/carol.token') : credential('carol')

def restart_worker
  path = '/tmp/worker.pid'
  pid = Integer(File.read(path))
  raise unless pid > 1
  Process.kill('KILL', pid)
  measure('Fedis worker restart') do
    -> { File.read(path).to_i.then { |current| current > 1 && current != pid } }
  end
end

# Nginx sends buffered HTTP/1.0 requests with Connection: close. Forward
# their signed bytes unchanged. Closing before relaying the first Create's
# 202 triggers a 502 for Mastodon. Fedis loses its in-flight lease.
EVENTS = Queue.new
server = TCPServer.new('127.0.0.1', 3002)
Thread.new do
  Thread.current.abort_on_exception = true
  dropped = false
  loop do
    client = server.accept
    begin
      header = client.gets("\r\n\r\n", 32_768)
      size = Integer(header[/^Content-Length: (\d+)/i, 1])
      raise unless size.between?(1, 1_048_576)
      body = client.read(size)
      response = TCPSocket.open('127.0.0.3', FEDIS_READER ? 3001 : 3000) do |socket|
        socket.write(header, body)
        socket.read
      end
      raise "Inbox returned #{response.split[1]}" unless response.split[1] == '202'
      doc = JSON.parse(body)
      kind = doc.fetch('type')
      if !ORDINARY && kind == 'Create' && !dropped
        # Interrupt the Fedis sender with the delivery lease still open.
        restart_worker unless FEDIS_READER
        dropped = true
      else
        client.write(response)
      end
      if %w[Create Update Delete].include?(kind)
        object = doc.fetch('object')
        EVENTS << [kind, doc.fetch('id'), object.is_a?(Hash) ? object.fetch('id') : object]
      end
    ensure
      client.close
    end
  end
end

def scalar(query, *args)
  DB.exec_params(query, args).column_values(0).sole
end

# Both servers require signed user actor reads. The setup has already
# resolved each remote account through the opposite server's signed fetch.
http = Net::HTTP.new('author.test', 443, nil)
http.use_ssl = true
http.ca_file = ENV.fetch('SSL_CERT_FILE')
http.open_timeout = http.read_timeout = 5
finger = http.get('/.well-known/webfinger?resource=acct:alice@author.test')
raise unless finger.code == '200' && finger.content_type == 'application/jrd+json'
record = JSON.parse(finger.body)
raise unless record.fetch('subject') == 'acct:alice@author.test'
link = record.fetch('links').find { |l| l['rel'] == 'self' && l['type'] == 'application/activity+json' }
actor = URI(link.fetch('href'))
raise unless actor.origin == 'https://author.test'
raise unless http.get(actor.request_uri, 'Accept' => 'application/activity+json').code == '401'
if FEDIS_READER
  alice = scalar('SELECT id FROM fedis.account_ids WHERE actor_uri=$1', actor.to_s)
else
  account = Account.find_by!(uri: actor.to_s)
  raise unless account.locked? && account.acct == 'alice@author.test'
  alice = account.id
end
puts 'C04: 200 WebFinger, 401 unsigned, signed resolution verified'

bob = measure('Follow request') do
  relation = api(BOB, "accounts/#{alice}/follow", :Post)
  raise unless relation.fetch('requested') && !relation.fetch('following')
  if FEDIS_READER
    -> { api(ALICE, 'follow_requests').find { |a| a.fetch('acct') == 'bob@reader.test' }&.fetch('id') }
  else
    -> { DB.exec('SELECT follower FROM fedis.local_follows WHERE NOT active').column_values(0).first }
  end
end
measure('Approval') do
  raise unless api(ALICE, "follow_requests/#{bob}/authorize", :Post).fetch('followed_by')
  if FEDIS_READER
    -> { scalar('SELECT active FROM fedis.local_follows') == 't' }
  else
    -> { api(BOB, "accounts/relationships?id[]=#{alice}").first.fetch('following') }
  end
end

# The ordinary worker removes the raw envelope on completion. Track only
# receipt IDs and activity digests in this disposable database so a replay
# has to complete a second job before the probe proceeds.
if FEDIS_READER
  DB.exec(<<~SQL)
    CREATE TABLE public.pair_receipts (id bigint PRIMARY KEY, digest bytea NOT NULL);
    CREATE FUNCTION public.track_receipt() RETURNS trigger LANGUAGE plpgsql
    SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    BEGIN
      INSERT INTO public.pair_receipts VALUES
        (NEW.id, sha256(convert_to(convert_from(NEW.body,'UTF8')::jsonb->>'id','UTF8')));
      RETURN NULL;
    END
    $$;
    CREATE TRIGGER track_receipt AFTER INSERT ON fedis.inbox
      FOR EACH ROW EXECUTE FUNCTION public.track_receipt();
  SQL
end

def completed(activity)
  if FEDIS_READER
    scalar(<<~SQL, activity).to_i
      SELECT count(*) FROM public.pair_receipts r WHERE digest=sha256(convert_to($1,'UTF8'))
      AND NOT EXISTS (SELECT FROM fedis.jobs WHERE kind IN ('inbox','incoming_note','incoming_response','incoming_activity') AND work_id=r.id)
    SQL
  else
    File.readlines('/tmp/completed', chomp: true).count(Digest::SHA256.hexdigest(activity))
  end
end

def observe(kind, uri, occurrence = 1)
  activity = nil
  measure("#{kind} #{occurrence}", limit: 90) do
    lambda do
      unless activity
        next if EVENTS.empty?
        event, activity, object = EVENTS.pop
        raise 'Unexpected delivery' unless event == kind && object == uri
        puts 'Private Create returned 202' if ORDINARY
      end
      next unless completed(activity) == occurrence
      if FEDIS_READER
        row = DB.exec_params('SELECT id, deleted_at IS NOT NULL FROM fedis.posts WHERE object_uri=$1', [uri]).values.sole
        raise unless row.last == (kind == 'Delete' ? 't' : 'f')
        raise if scalar(<<~SQL) != '0'
          SELECT count(*) FROM fedis.incoming_recipients r JOIN fedis.accounts a ON a.id=r.recipient
          WHERE a.username='carol'
        SQL
        row.first
      elsif kind == 'Delete'
        Status.uncached { !Status.exists?(uri:) && Tombstone.exists?(uri:) }
      else
        id = Status.uncached { Status.where(uri:).sole.id.to_s }
        id if api(BOB, 'timelines/home').any? { |s| s.fetch('id') == id && s.fetch('uri') == uri }
      end
    end
  end.then { |result| [activity, result] }
end

first, second = Array.new(2) { SecureRandom.hex }
post = api(ALICE, 'statuses', :Post, { visibility: 'private', status: first })
source = "statuses/#{post.fetch('id')}"
uri = api(ALICE, source).fetch('uri')
if ORDINARY
  begin
    _, id = observe('Create', uri)
  rescue RuntimeError => e
    raise unless e.message == 'Create 1 timed out'
    state = DB.exec_params(<<~SQL, [uri]).values.sole
      SELECT j.run_at <= now(), j.generation, j.lease_until IS NULL,
             EXISTS (SELECT FROM fedis.posts WHERE object_uri=$1)
      FROM fedis.inbox i LEFT JOIN fedis.jobs j ON j.kind IN ('inbox','incoming_note','incoming_response','incoming_activity') AND j.work_id=i.id
      WHERE convert_from(i.body,'UTF8')::jsonb->>'type'='Create'
        AND convert_from(i.body,'UTF8')::jsonb#>>'{object,id}'=$1
    SQL
    puts "Create deadline: due=#{state[0]} generation=#{state[1]} unleased=#{state[2]} imported=#{state[3]}"
    raise
  end
  check_views(id, uri, [first], timeline: false)
  exit
end
create, id = observe('Create', uri)
check_views(id, uri, [first], timeline: !FEDIS_READER)
# The reference sender retries through Sidekiq. Restart the Fedis reader
# between attempts, after the first committed import.
restart_worker if FEDIS_READER
raise 'Create changed on retry' unless observe('Create', uri, 2) == [create, id]
check_views(id, uri, [first], timeline: !FEDIS_READER)
api(ALICE, source, :Put, { status: second })
raise unless observe('Update', uri).last == id
check_views(id, uri, [first, second], timeline: !FEDIS_READER)
api(ALICE, source, :Delete)
observe('Delete', uri)
check_views(id, uri, [], timeline: !FEDIS_READER)

# Exchange single and multiple choice on the same status URI.
question = { visibility: 'private', status: SecureRandom.hex,
             poll: { options: %w[red green], multiple: false, expires_in: 600 } }
local = api(ALICE, 'statuses', :Post, question)
path = "statuses/#{local.fetch('id')}"
question_uri = api(ALICE, path).fetch('uri')
remote = observe('Create', question_uri).last
def check_question(remote, spec)
  poll = api(BOB, "statuses/#{remote}").fetch('poll')
  raise unless poll.fetch('multiple') == spec.fetch(:multiple) && !poll.fetch('expired')
  raise unless poll.fetch('options').map { |option| option.fetch('title') } == spec.fetch(:options)
  api(CAROL, "statuses/#{remote}", expected: 404)
end
def check_vote(path, remote, question_uri, choice)
  # The peer derives both edit and tally activity IDs from whole seconds.
  sleep 1 if FEDIS_READER
  poll = api(BOB, "statuses/#{remote}").fetch('poll')
  result = api(BOB, "polls/#{poll.fetch('id')}/votes", :Post, { 'choices[]' => [choice] })
  raise unless result.fetch('voted') && result.fetch('own_votes') == [choice]
  measure('Author received vote') do
    -> { api(ALICE, path).dig('poll', 'options', choice, 'votes_count') == 1 }
  end
  # Advance both three-minute waits in the disposable peer. An earlier
  # signed GET can still be cached under the same status key after an edit.
  if FEDIS_READER
    Status.uncached do
      status = Status.find(path.split('/').last)
      Rails.cache.delete("statuses/show:#{status.cache_key}")
      ActivityPub::DistributePollUpdateWorker.new.perform(status.id)
    end
  end
  raise unless observe('Update', question_uri).last == remote
  poll = api(BOB, "statuses/#{remote}").fetch('poll')
  raise unless poll.fetch('votes_count') == 1 && poll.dig('options', choice, 'votes_count') == 1
  raise unless poll.fetch('own_votes') == [choice]
  api(CAROL, "statuses/#{remote}", expected: 404)
end
check_question(remote, question[:poll])
check_vote(path, remote, question_uri, 0)
sleep 1
question[:poll].merge!(options: %w[red blue], multiple: true)
api(ALICE, path, :Put, question.except(:visibility))
raise unless observe('Update', question_uri).last == remote
check_question(remote, question[:poll])
raise unless api(ALICE, path).dig('poll', 'votes_count').zero?
check_vote(path, remote, question_uri, 1)
puts 'Question choices, mode, vote reset, private ballots and tally updates checked'

# A public parent has a different database identity on each side.
# Confirm the receiver maps the URI to its own ID, including after an edit.
parent = api(ALICE, 'statuses', :Post, { visibility: 'public', status: SecureRandom.hex })
parent = api(ALICE, "statuses/#{parent.fetch('id')}")
parent_id = observe('Create', parent.fetch('uri')).last
reply = api(ALICE, 'statuses', :Post, { visibility: 'private', status: SecureRandom.hex,
                                      in_reply_to_id: parent.fetch('id') })
reply = api(ALICE, "statuses/#{reply.fetch('id')}")
reply_id = observe('Create', reply.fetch('uri')).last
def check_parent(reply_id, parent_id)
  path = "statuses/#{reply_id}"
  raise unless api(BOB, path).fetch('in_reply_to_id') == parent_id
  api(CAROL, path, expected: 404)
  raise unless api(CAROL, "statuses/#{parent_id}").fetch('id') == parent_id
end
check_parent(reply_id, parent_id)
# Mastodon rounds wire timestamps to seconds. The fixture handles only
# strictly newer edits, so avoid an ambiguous same-second Update.
sleep 1 if FEDIS_READER
api(ALICE, "statuses/#{reply.fetch('id')}", :Put, { status: SecureRandom.hex })
raise unless observe('Update', reply.fetch('uri')).last == reply_id
check_parent(reply_id, parent_id)
puts 'Reply parent resolved before and after edit, independent access verified'

# Bob reacts to Alice's public parent. Wait for the authoritative counts
# after each operation, including the second generation on the same pair.
parent_path = "statuses/#{parent.fetch('id')}"
[["favourite", "favourites_count"], ["reblog", "reblogs_count"]].each do |action, field|
  2.times do
    [[action, 1], ["un#{action}", 0]].each do |verb, count|
      api(BOB, "statuses/#{parent_id}/#{verb}", :Post)
      measure(verb) { -> { api(ALICE, parent_path).fetch(field) == count } }
    end
  end
end

if FEDIS_READER
  # Alice changes who may quote her post. Fedis then says the same as Mastodon,
  # which dates each change to the second.
  { 'nobody' => 'denied', 'followers' => 'denied', 'public' => 'automatic' }.each do |policy, answer|
    sleep 1.1
    api(ALICE, "#{parent_path}/interaction_policy", :Put, { quote_approval_policy: policy })
    measure("Quote policy #{policy}") do
      lambda do
        ours, theirs = [api(CAROL, "statuses/#{parent_id}"), api(ALICE, parent_path)].map { |s| s.fetch('quote_approval') }
        ours.fetch('current_user') == answer && %w[automatic manual].all? { |key| ours.fetch(key) == theirs.fetch(key) }
      end
    end
  end
  comment = SecureRandom.hex
  quote = api(BOB, 'statuses', :Post, { visibility: 'public', status: comment, quoted_status_id: parent_id })
  path = "statuses/#{quote.fetch('id')}"
  measure('Quote acceptance') do
    -> { api(CAROL, path).dig('quote', 'quoted_status', 'id') == parent_id }
  end
  remote = api(ALICE, "#{parent_path}/quotes").find { |item| item.fetch('content').include?(comment) }
  api(ALICE, "#{parent_path}/quotes/#{remote.fetch('id')}/revoke", :Post)
  measure('Quote withdrawal') do
    lambda do
      current = api(CAROL, path)
      current.fetch('content').include?(comment) && current.dig('quote', 'state') == 'revoked' &&
        current.dig('quote', 'quoted_status').nil?
    end
  end

  # Alice names Bob here, Dana whom both servers know and Erin whom only
  # Mastodon knows. No address of third.test leads anywhere.
  %w[dana erin].each do |name|
    uri = "https://third.test/users/#{name}"
    Account.create!(username: name, domain: 'third.test', uri:, url: uri, protocol: :activitypub,
                    inbox_url: "#{uri}/inbox", public_key: OpenSSL::PKey::RSA.new(2048).public_to_pem,
                    last_webfingered_at: Time.now.utc)
  end
  scalar("SELECT fedis.cache_actor($1,'dana','third.test',$1 || '#key','pem',$1 || '/inbox',NULL)",
         'https://third.test/users/dana')
  accts = ->(status) { status.fetch('mentions').map { |m| m.fetch('acct') }.sort }
  %w[public private direct].each do |visibility|
    texts = Array.new(3) { SecureRandom.hex }
    post = api(ALICE, 'statuses', :Post,
               { visibility:, status: "@bob@reader.test @dana@third.test @erin@third.test #{texts[0]}" })
    source = "statuses/#{post.fetch('id')}"
    id = measure("Names in a #{visibility} post") do
      -> { DB.exec_params('SELECT id FROM fedis.posts WHERE object_uri=$1', [post.fetch('uri')]).column_values(0).first }
    end
    # Bob sees everybody Mastodon lists, except for Erin.
    check = lambda do |text, names|
      status = api(BOB, "statuses/#{id}")
      raise 'Unexpected text' unless status.fetch('content').include?(text)
      raise "Fedis lists #{accts.call(status)}" unless accts.call(status) == names
      theirs = accts.call(api(ALICE, source)) - ['erin@third.test']
      raise "Mastodon lists #{theirs}" unless theirs.map { |acct| acct.delete_suffix('@reader.test') } == names
    end
    check.call(texts[0], %w[bob dana@third.test])
    edit = lambda do |status|
      sleep 1
      EVENTS.clear
      api(ALICE, source, :Put, { status: })
      raise unless EVENTS.pop(timeout: 30)&.values_at(0, 2) == ['Update', post.fetch('uri')]
      measure("Edit of a #{visibility} post") { -> { scalar('SELECT count(*) FROM fedis.inbox') == '0' } }
    end
    edit.call("@bob@reader.test @carol@reader.test @erin@third.test #{texts[1]}")
    check.call(texts[1], %w[bob carol])
    api(CAROL, "statuses/#{id}", expected: visibility == 'public' ? 200 : 404)
    # A protected post that no longer addresses Bob keeps its old text here.
    edit.call("@dana@third.test #{texts[2]}")
    if visibility == 'public'
      check.call(texts[2], %w[dana@third.test])
    else
      raise unless api(BOB, "statuses/#{id}").fetch('content').include?(texts[1])
    end
    api(ALICE, source, :Delete)
    measure("Deletion of a #{visibility} post") do
      -> { scalar('SELECT count(*) FROM fedis.posts WHERE id=$1 AND deleted_at IS NOT NULL', id) == '1' }
    end
    api(BOB, "statuses/#{id}", expected: 404)
  end
  puts 'Names in public, private and direct posts compared before and after edits'
end

unless FEDIS_READER
  # The worker must close hidden polls without another vote or an edit.
  poll = api(ALICE, 'statuses', :Post, { visibility: 'public', status: SecureRandom.hex,
    poll: { options: %w[one two], multiple: false, hide_totals: true, expires_in: 600 } })
  poll = api(ALICE, "statuses/#{poll.fetch('id')}")
  remote = observe('Create', poll.fetch('uri')).last
  question = api(BOB, "statuses/#{remote}").fetch('poll')
  api(BOB, "polls/#{question.fetch('id')}/votes", :Post, { 'choices[]' => [1] })
  measure('Hidden vote') { -> { scalar('SELECT votes FROM fedis.polls WHERE post_id=$1', poll.fetch('id')) == '1' } }
  DB.exec_params("UPDATE fedis.polls SET expires_at=now()-interval '1 second' WHERE post_id=$1", [poll.fetch('id')])
  observe('Update', poll.fetch('uri'))
  measure('Final tally') do
    lambda do
      current = api(BOB, "statuses/#{remote}").fetch('poll')
      current.fetch('expired') && current.dig('options', 1, 'votes_count') == 1
    end
  end

  # An edit without the text takes the rest of the post away.
  full = api(ALICE, 'statuses', :Post, { visibility: 'public', status: SecureRandom.hex, spoiler_text: 'Rain',
    sensitive: true, language: 'de', poll: { options: %w[one two], expires_in: 600 } })
  shape = ->(status) { status.values_at('spoiler_text', 'sensitive', 'language') + [status['poll'].nil?] }
  remote = observe('Create', full.fetch('uri')).last
  raise unless shape.(api(BOB, "statuses/#{remote}")) == ['Rain', true, 'de', false]
  full = api(ALICE, "statuses/#{full.fetch('id')}", :Put,
    { spoiler_text: '', sensitive: false, language: nil, poll: nil })
  raise unless observe('Update', full.fetch('uri')).last == remote
  shown = api(BOB, "statuses/#{remote}")
  raise "Unexpected edit #{shape.(shown)}" unless [full, shown].all? { |s| shape.(s) == ['', false, nil, true] }
  raise unless shown.fetch('content') == full.fetch('content')
  puts 'Mastodon follows an edit that removes the warning, the language and the poll'

  post = api(ALICE, 'statuses', :Post, { visibility: 'public', quote_approval_policy: 'public',
                                         status: "Hello @bob@reader.test, https://example.org/a?b=1&c=\"2\" " \
                                                 "#Rain <b> #{SecureRandom.hex}" })
  post = api(ALICE, "statuses/#{post.fetch('id')}")
  remote = observe('Create', post.fetch('uri')).last
  shown = api(BOB, "statuses/#{remote}")
  raise unless shown.fetch('mentions').any? { |m| m.fetch('username') == 'bob' }
  links = [post, shown].map do |status|
    html = Nokogiri::HTML5.fragment(status.fetch('content'))
    raise 'Unexpected element' unless (html.css('*').map(&:name) - %w[p a span]).empty?
    html.css('a').map { |a| [a['href'], a['class'], a.text] }
  end
  raise "Unexpected links #{links}" unless links.uniq == [[
    [ActivityPub::TagManager.instance.uri_for(Account.find_local('bob')), 'u-url mention', '@bob'],
    ['https://example.org/a?b=1&c=', nil, 'https://example.org/a?b=1&c='],
    ['https://author.test/tags/rain', 'mention hashtag', '#Rain']
  ]]
  puts 'Mastodon shows the links of a post as Fedis wrote them'
  approval = api(BOB, "statuses/#{remote}").fetch('quote_approval')
  raise "Unexpected approval #{approval}" unless approval == { 'automatic' => ['public'], 'manual' => [], 'current_user' => 'automatic' }
  quote = api(BOB, 'statuses', :Post, { visibility: 'public', status: SecureRandom.hex, quoted_status_id: remote })
  path = "statuses/#{quote.fetch('id')}"
  measure('Fedis quote approval', limit: 60) { -> { api(BOB, path).dig('quote', 'state') == 'accepted' } }
  item = scalar('SELECT id FROM fedis.posts WHERE object_uri=$1', quote.fetch('uri'))
  api(ALICE, "statuses/#{item}/quote/revoke", :Post)
  measure('Fedis quote withdrawal', limit: 60) { -> { api(BOB, path).dig('quote', 'state') == 'revoked' } }
  # Alice decides about quotes of another post. Her alert says which one it is.
  asked = api(ALICE, 'statuses', :Post, { visibility: 'unlisted', status: SecureRandom.hex })
  quiet = measure('Quiet post') { -> { Status.uncached { Status.find_by(uri: asked.fetch('uri'))&.id } } }
  raise unless api(BOB, "statuses/#{quiet}").dig('quote_approval', 'current_user') == 'manual'
  { 'approve' => 'accepted', 'deny' => 'rejected' }.each do |decision, state|
    quote = api(BOB, 'statuses', :Post, { visibility: 'public', status: SecureRandom.hex, quoted_status_id: quiet })
    path = "statuses/#{quote.fetch('id')}"
    alert = measure('Quote request', limit: 60) do
      -> { api(ALICE, 'notifications?types[]=quote').find { |item| item.dig('status', 'uri') == quote.fetch('uri') } }
    end
    request = alert.dig('status', 'quote')
    raise "Unexpected request #{request}" unless request.values_at('state', 'decisions') == ['pending', %w[approve deny]] &&
                                                 request.dig('quoted_status', 'id') == asked.fetch('id')
    raise unless api(BOB, path).dig('quote', 'state') == 'pending'
    api(ALICE, "statuses/#{alert.dig('status', 'id')}/quote/#{decision}", :Post)
    measure("Quote #{state}", limit: 60) { -> { api(BOB, path).dig('quote', 'state') == state } }
  end

  # The addresses of the pages lead Mastodon to the profile and the post. The
  # post keeps its identity, even if Mastodon received it under its old address.
  page = "https://author.test/@alice/#{post.fetch('id')}"
  raise unless post.fetch('url') == page && Status.find(remote).url == page
  raise unless ResolveURLService.new.call(page)&.id.to_s == remote
  raise unless ResolveURLService.new.call('https://author.test/@alice')&.id.to_s == alice.to_s
  raise unless ResolveURLService.new.call("https://author.test/@alice/#{parent_id}").nil?
  Status.find(remote).update_columns(url: post.fetch('uri'))
  text = SecureRandom.hex
  EVENTS.clear # The withdrawn approval
  api(ALICE, "statuses/#{post.fetch('id')}", :Put, { status: text })
  raise unless observe('Update', post.fetch('uri')).last == remote
  raise unless api(BOB, "statuses/#{remote}").fetch('content').include?(text)
  api(ALICE, "statuses/#{post.fetch('id')}", :Delete)
  observe('Delete', post.fetch('uri'))
  raise unless ResolveURLService.new.call(page).nil?
  puts 'Pages of the profile and the post resolved, edit and deletion verified'

  # A private conversation with two people. Everybody has an own delivery to
  # their personal inbox, and Dave on the same server gets nothing.
  dave = User.create!(account: Account.new(username: 'dave'), email: 'dave@reader.test',
                      password: SecureRandom.hex, agreement: true,
                      bypass_registration_checks: true, confirmed_at: Time.current)
  dave.approve!
  viewers = { 'bob' => BOB, 'carol' => CAROL, 'dave' => credential('dave') }
  EVENTS.clear
  deliver = lambda do |kind, item, copies|
    events = []
    measure("Private #{kind} for #{copies}") do
      lambda do
        events << EVENTS.pop until EVENTS.empty?
        next if events.size < copies
        raise 'Unexpected delivery' unless events.size == copies && events.uniq.size == 1
        raise 'Unexpected activity' unless events[0].values_at(0, 2) == [kind, item.fetch('uri')]
        completed(events[0][1]) == copies
      end
    end
    Status.uncached { Status.find_by(uri: item.fetch('uri'))&.id.to_s }
  end
  # Compare access, audience, names and text for all three of them.
  check = lambda do |id, readers, text = nil, names = %w[alice@author.test bob carol], audience = 'direct'|
    viewers.each do |name, token|
      status = api(token, "statuses/#{id}", expected: readers.include?(name) ? 200 : 404)
      next unless readers.include?(name)
      raise "#{name}: #{status['visibility']}" unless status.fetch('visibility') == audience
      raise unless status.fetch('content').include?(text)
      raise unless (status.fetch('mentions').map { |m| m.fetch('acct') } - names).empty?
    end
  end
  write = lambda do |form, copies|
    key = SecureRandom.hex
    form = { visibility: 'direct' }.merge(form)
    item = api(ALICE, 'statuses', :Post, form, retry_key: key)
    raise 'Retry differs' unless api(ALICE, 'statuses', :Post, form, retry_key: key).fetch('id') == item.fetch('id')
    [item, deliver.call('Create', item, copies)]
  end
  both = %w[bob carol]
  handles = both.map { |name| "@#{name}@reader.test" }.join(' ')
  ids = both.to_h { |name| [name, scalar('SELECT account_id FROM fedis.remote_actors WHERE handle=$1', "#{name}@reader.test")] }

  # As Elk and Mastodon for Android write it, and with the field of Fedis
  root, root_id = write.call({ status: "#{handles} lunch?" }, 2)
  raise unless root.fetch('mentions').map { |m| m.fetch('acct') } == %w[bob@reader.test carol@reader.test]
  check.call(root_id, both, 'lunch?')
  only, only_id = write.call({ status: 'surprise for Carol', recipient_ids: [ids['bob']] }, 1)
  check.call(only_id, %w[bob], 'surprise')

  answer = api(BOB, 'statuses', :Post, { visibility: 'direct', in_reply_to_id: root_id,
                                         status: '@alice@author.test @carol noon' })
  local = measure('Private answer') do
    -> { api(ALICE, "statuses/#{root.fetch('id')}/context").fetch('descendants').first }
  end
  raise unless local.fetch('uri') == answer.fetch('uri') && local.fetch('visibility') == 'direct'
  last, last_id = write.call({ status: "#{handles} see you", in_reply_to_id: local.fetch('id') }, 2)
  check.call(last_id, both, 'see you')
  both.each do |name|
    status = api(viewers[name], "statuses/#{last_id}")
    raise 'Thread lost' unless status.fetch('in_reply_to_id') == answer.fetch('id')
  end
  measure('Private alert and conversation') do
    lambda do
      api(BOB, 'notifications?types[]=mention').any? { |n| n.dig('status', 'id') == last_id } &&
        api(BOB, 'conversations').any? { |c| c.dig('last_status', 'id') == last_id }
    end
  end
  # Mastodon holds back what Carol gets from somebody she does not follow.
  measure('Request to Carol') do
    -> { api(CAROL, 'notifications/requests').any? { |r| r.dig('account', 'acct') == 'alice@author.test' } }
  end
  raise unless Status.where(id: [root_id, answer.fetch('id'), last_id]).pluck(:conversation_id).uniq.size == 1
  raise unless Status.find(only_id).conversation_id != Status.find(root_id).conversation_id

  # An edit without Carol's name keeps her, and no edit adds anybody.
  sleep 1
  api(ALICE, "statuses/#{root.fetch('id')}", :Put, { status: '@bob@reader.test @dave@reader.test at one' })
  raise unless deliver.call('Update', root, 2) == root_id
  check.call(root_id, both, 'at one')
  api(ALICE, "statuses/#{only.fetch('id')}", :Delete)
  deliver.call('Delete', only, 1)
  check.call(only_id, [])

  # Bob follows Alice. A name in a private post gives Carol nothing, her ID does.
  named, named_id = write.call({ visibility: 'private', status: "#{handles} for followers" }, 1)
  check.call(named_id, %w[bob], 'for followers', [], 'private')
  raise unless named.fetch('mentions').empty?
  silent, silent_id = write.call({ visibility: 'private', status: 'silent copy', recipient_ids: [ids['carol']] }, 2)
  check.call(silent_id, both, 'silent copy', [], 'private')
  raise unless silent.fetch('mentions').empty?
  sleep 1
  api(ALICE, "statuses/#{silent.fetch('id')}", :Put, { status: 'now for @carol@reader.test' })
  deliver.call('Update', silent, 2)
  check.call(silent_id, both, 'now for', %w[carol], 'private')

  refuse = lambda do |status|
    api(ALICE, 'statuses', :Post, { visibility: 'direct', status: }, expected: 422)
  end
  refuse.call("#{handles} @dave@reader.test")
  api(ALICE, "accounts/#{ids['carol']}/block", :Post)
  refuse.call(handles)
  post, id = write.call({ status: '@bob@reader.test without her' }, 1)
  check.call(id, %w[bob], 'without her')
  api(ALICE, "statuses/#{last.fetch('id')}", :Put, { status: 'only for Bob now' })
  deliver.call('Update', last, 1)
  api(ALICE, "statuses/#{post.fetch('id')}", :Delete)
  deliver.call('Delete', post, 1)
  check.call(id, [])
  puts 'Private conversation, edit, deletion and refusals checked for three people'
  EVENTS.clear

  name = "Alice #{SecureRandom.hex(3)}"
  api(ALICE, 'accounts/update_credentials', :Patch, { display_name: name, note: 'New bio' })
  measure('Profile Update') do
    lambda do
      updated = api(BOB, "accounts/#{alice}")
      updated.fetch('display_name') == name && updated.fetch('note').include?('New bio')
    end
  end
end
