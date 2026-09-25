import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from socketserver import StreamRequestHandler, ThreadingTCPServer
from threading import Thread
from urllib.parse import urlsplit


class Smtp(StreamRequestHandler):
    def handle(self):
        self.wfile.write(b"220 mock SMTP\r\n")
        in_data = False
        for line in self.rfile:
            if in_data:
                if line == b".\r\n":
                    in_data = False
                    self.wfile.write(b"250 queued\r\n")
                continue
            if line.upper().startswith(b"DATA"):
                in_data = True
                self.wfile.write(b"354 end with .\r\n")
            else:
                self.wfile.write(b"250 ok\r\n")


class Handler(BaseHTTPRequestHandler):
    def respond(self, status, body, content_type="application/json"):
        self.send_response(status); self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)

    def do_GET(self):
        path = urlsplit(self.path).path
        if path == "/fault/error": self.respond(503, b'{"error":"synthetic"}')
        elif path == "/fault/delay": time.sleep(.1); self.respond(200, b'{"status":"delayed"}')
        elif path == "/fault/disconnect": self.close_connection = True
        elif path in ("/torznab/api", "/newznab/api"): self.respond(200, b'<?xml version="1.0"?><rss><channel><title>synthetic</title></channel></rss>', "application/xml")
        elif path == "/oidc/.well-known/openid-configuration": self.respond(200, b'{"issuer":"http://mock-services:19003/oidc","jwks_uri":"http://mock-services:19003/oidc/jwks"}')
        elif path == "/oidc/jwks": self.respond(200, b'{"keys":[]}')
        elif path == "/import-list": self.respond(200, b'[{"title":"Synthetic Series","tvdbId":1}]')
        elif path == "/metadata": self.respond(200, b'{"title":"Synthetic Series","images":[]}')
        else: self.respond(200, b'{"status":"ok"}')

    def do_POST(self):
        path = urlsplit(self.path).path
        self.respond(503, b'{"error":"synthetic"}') if path == "/fault/error" else self.respond(204, b"")

    def log_message(self, *_): pass


Thread(target=ThreadingTCPServer(("0.0.0.0", 19004), Smtp).serve_forever, daemon=True).start()
HTTPServer(("0.0.0.0", 19003), Handler).serve_forever()
