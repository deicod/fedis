# Run inside the isolated v5.0.4 image by the mastodon_signatures Rust test.
require 'openssl'
require 'active_support'
require 'active_support/core_ext'
require 'rack'
require 'linzer/rack'
require_relative 'app/lib/signed_request'

Capture = Struct.new(:headers, :rack_request, :raw_post) do
  def post?
    rack_request.post?
  end
end

Keypair = Struct.new(:linzer_public_key)
require 'json'
require 'uri'
require 'base64'
require 'time'
require_relative 'app/lib/http_signature_draft'

# Verify the bytes Mastodon would sign using only Fedis's published key.
Key = Struct.new(:public_key, :signature) do
  def sign(digest, bytes)
    raise 'signature mismatch' unless public_key.verify(digest, signature, bytes)

    signature
  end
end

STDIN.each_line do |line|
  request = JSON.parse(line)
  headers = request.fetch('headers')
  signature = headers.fetch('signature')
  key = request.fetch('key')
  if headers.key?('signature-input')
    target = "https://#{headers.fetch('host')}#{request.fetch('target')}"
    env = Rack::MockRequest.env_for(target, method: request.fetch('verb').upcase)
    headers.each do |name, value|
      field = name.upcase.tr('-', '_')
      env[field == 'CONTENT_TYPE' ? field : "HTTP_#{field}"] = value
    end
    capture = Capture.new(headers, Rack::Request.new(env), request.fetch('body'))
    message = SignedRequest::HttpMessageSignature.new(capture)
    raise 'wrong key' unless message.key_id == key.fetch('id')

    message.verify_signature_strength!
    message.verify_body_digest!
    public_key = Linzer.new_rsa_v1_5_sha256_public_key(key.fetch('publicKeyPem'))
    raise 'signature mismatch' unless message.verified?(Keypair.new(public_key))

    next
  end

  verifier = Key.new(OpenSSL::PKey.read(key.fetch('publicKeyPem')),
                     Base64.strict_decode64(signature.match(/,signature="([^"]+)"/)[1]))
  covered = headers.slice('host', 'date')
  Time.httpdate(covered.fetch('date'))
  if request.fetch('verb') == 'post'
    covered['content-type'] = 'application/activity+json'
    covered['digest'] = "SHA-256=#{Digest::SHA256.base64digest(request.fetch('body'))}"
  end
  raise 'header mismatch' unless headers.slice(*covered.keys) == covered

  expected = HttpSignatureDraft.new(verifier, key.fetch('id')).sign(
    covered, request.fetch('verb'), URI.parse(request.fetch('target'))
  )
  raise 'signature format mismatch' unless signature == expected
end
