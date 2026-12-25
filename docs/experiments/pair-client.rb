require 'net/http'

def credential(name)
  user = Account.find_by!(username: name, domain: nil).user
  Doorkeeper::AccessToken.create!(application: Doorkeeper::Application.find_by!(superapp: true),
                                 resource_owner_id: user.id, scopes: 'read write').token
end

def api(token, path, verb = :Get, form = nil, expected: 200, retry_key: nil)
  host = token == ALICE ? 'author.test' : 'reader.test'
  http = Net::HTTP.new(host, 443, nil)
  http.use_ssl = true
  http.ca_file = ENV.fetch('SSL_CERT_FILE')
  http.open_timeout = http.read_timeout = 5
  req = Net::HTTP.const_get(verb).new("/api/v1/#{path}")
  req['Authorization'] = "Bearer #{token}"
  req['Idempotency-Key'] = retry_key if retry_key
  if form&.key?(:poll) || form&.key?(:recipient_ids)
    req['Content-Type'] = 'application/json'
    req.body = JSON.generate(form)
  elsif path == 'accounts/update_credentials'
    req.set_form(form.transform_keys(&:to_s).to_a, 'multipart/form-data')
  elsif form
    req.set_form_data(form)
  end
  res = http.request(req)
  raise "#{host} #{verb} #{path}: expected #{expected}, got #{res.code}" unless res.code.to_i == expected
  body = JSON.parse(res.body)
  if expected == 404
    raise 'Unexpected denial body' unless body.keys == ['error'] && body['error'].is_a?(String)
  end
  body
end

def measure(event, limit: 30)
  start = Process.clock_gettime(Process::CLOCK_MONOTONIC)
  poll = yield
  loop do
    result = poll.call
    elapsed = Process.clock_gettime(Process::CLOCK_MONOTONIC) - start
    raise "#{event} timed out" if elapsed > limit
    if result
      puts format('%s observed after %.3f s', event, elapsed)
      return result
    end
    sleep 0.2
  end
end

def check_views(id, uri, versions, timeline: true)
  path = "statuses/#{id}"
  [BOB, CAROL].each do |viewer|
    visible = viewer == BOB && !versions.empty?
    matches = []
    if timeline
      home = api(viewer, 'timelines/home')
      matches = home.select { |s| s.fetch('uri') == uri }
      raise 'Unexpected home timeline' unless matches.size == (visible ? 1 : 0)
    end
    expected = visible ? 200 : 404
    post = api(viewer, path, expected:)
    history = api(viewer, "#{path}/history", expected:)
    next unless visible

    [post, *matches].each do |s|
      raise unless s.fetch_values('id', 'uri', 'visibility') == [id, uri, 'private']
      raise unless s.fetch('content').include?(versions.last)
      raise unless s.fetch('edited_at').nil? == (versions.size == 1)
    end
    raise 'Unexpected history length' unless history.size == versions.size
    history.zip(versions).each { |h, v| raise unless h.fetch('content').include?(v) }
  end
  puts "Both viewers checked (home: #{timeline}) (Bob versions: #{versions.size})"
end
