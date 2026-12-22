"""Isolated HTTPS proxy and two cookie jars for the browser session test."""

import http.client
import http.cookiejar
import http.server
import json
import socket
import ssl
import sys
import threading
import urllib.error
import urllib.request

HOST = "fedis.test"
ORIGIN = "https://" + HOST
backend = int(sys.argv[1])


class Proxy(http.server.BaseHTTPRequestHandler):
    def forward(self):
        if self.headers.get_all("Host") != [HOST]:
            self.send_error(400)
            return
        upstream = http.client.HTTPConnection("127.0.0.1", backend, timeout=5)
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        upstream.request(self.command, self.path, body, dict(self.headers))
        response = upstream.getresponse()
        self.send_response(response.status)
        for k, v in response.getheaders():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(response.read())
        upstream.close()

    do_GET = do_POST = forward

    def log_message(self, *args):
        pass


server = http.server.HTTPServer(("127.0.0.1", 0), Proxy)
tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain("cert", "key")
server.socket = tls.wrap_socket(server.socket, server_side=True)
threading.Thread(target=server.serve_forever, daemon=True).start()


# Like curl --connect-to, keep the default HTTPS port in the URL, Host and
# origin while connecting only to this test's ephemeral loopback socket.
class LocalConnection(http.client.HTTPSConnection):
    def connect(self):
        assert self.host == HOST and self.port == 443
        connection = socket.create_connection(server.server_address, timeout=5)
        self.sock = self._context.wrap_socket(connection, server_hostname=HOST)


class LocalTLS(urllib.request.HTTPSHandler):
    def https_open(self, request):
        return self.do_open(LocalConnection, request, context=self._context)


def browser():
    jar = http.cookiejar.CookieJar()
    return jar, urllib.request.build_opener(
        urllib.request.ProxyHandler({}),
        LocalTLS(context=ssl.create_default_context(cafile="cert")),
        urllib.request.HTTPCookieProcessor(jar),
    )


browsers = [browser(), browser()]
for line in sys.stdin:
    index, replacement, form, origin, *post = json.loads(line)
    jar, client = browsers[index]
    if replacement:
        next(iter(jar)).value = replacement
    headers = {"X-Forwarded-Host": HOST}
    if origin:
        headers["Origin"] = origin
    path = "/session" if form is None else "/logout"
    if post:
        path, token = post
        headers["X-CSRF-Token"] = token
        headers["Content-Type"] = "application/json"
        form = json.dumps(form)
    request = urllib.request.Request(
        ORIGIN + path,
        None if form is None else form.encode(),
        headers,
    )
    try:
        result = client.open(request, timeout=5)
    except urllib.error.HTTPError as error:
        result = error
    with result:
        print(
            json.dumps(
                [
                    result.status,
                    result.headers.get("Set-Cookie"),
                    result.read().decode(),
                    next((item.value for item in jar), None),
                ]
            ),
            flush=True,
        )
