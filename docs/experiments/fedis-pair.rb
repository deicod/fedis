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

  post = api(ALICE, 'statuses', :Post, { visibility: 'public', quote_approval_policy: 'public',
                                         status: "Hello @bob@reader.test #{SecureRandom.hex}" })
  post = api(ALICE, "statuses/#{post.fetch('id')}")
  remote = observe('Create', post.fetch('uri')).last
  raise unless api(BOB, "statuses/#{remote}").fetch('mentions').any? { |m| m.fetch('username') == 'bob' }
  quote = api(BOB, 'statuses', :Post, { visibility: 'public', status: SecureRandom.hex, quoted_status_id: remote })
  path = "statuses/#{quote.fetch('id')}"
  measure('Fedis quote approval', limit: 60) { -> { api(BOB, path).dig('quote', 'state') == 'accepted' } }
  item = scalar('SELECT id FROM fedis.posts WHERE object_uri=$1', quote.fetch('uri'))
  api(ALICE, "statuses/#{item}/quote/revoke", :Post)
  measure('Fedis quote withdrawal', limit: 60) { -> { api(BOB, path).dig('quote', 'state') == 'revoked' } }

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

  name = "Alice #{SecureRandom.hex(3)}"
  api(ALICE, 'accounts/update_credentials', :Patch, { display_name: name, note: 'New bio' })
  measure('Profile Update') do
    lambda do
      updated = api(BOB, "accounts/#{alice}")
      updated.fetch('display_name') == name && updated.fetch('note').include?('New bio')
    end
  end
end
