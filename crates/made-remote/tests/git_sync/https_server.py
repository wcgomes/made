"""Loopback HTTPS server running `git http-backend` for the sync tests.

Usage: https_server.py <project root> <certificate> <key>

Prints the port it listens on, then serves until killed. Paths:

- `/<repo>`: anonymous fetch and push.
- `/auth/<repo>`: needs basic authentication `made:sesame`.
- `/echo/<repo>`: answers every request with a git `ERR` line that repeats a
  URL with user information, as a misbehaving server would.
"""
import base64
import http.server
import os
import ssl
import subprocess
import sys

ROOT, CERT, KEY = sys.argv[1:4]
CREDENTIAL = 'Basic ' + base64.b64encode(b'made:sesame').decode()


def pkt(text):
    data = text.encode()
    return b'%04x' % (len(data) + 4) + data


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.serve()

    def do_POST(self):
        self.serve()

    def serve(self):
        path, _, query = self.path.partition('?')
        user = ''
        if path.startswith('/echo/'):
            body = (pkt('# service=git-upload-pack\n') + b'0000' +
                    pkt('ERR denied for https://made:sesame@127.0.0.1/echo\n'))
            self.send_response(200)
            self.send_header('Content-Type', 'application/x-git-upload-pack-advertisement')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if path.startswith('/auth/'):
            if self.headers.get('Authorization') != CREDENTIAL:
                self.send_response(401)
                self.send_header('WWW-Authenticate', 'Basic realm="made"')
                self.send_header('Content-Length', '0')
                self.end_headers()
                return
            path = path[len('/auth'):]
            user = 'made'
        length = int(self.headers.get('Content-Length') or 0)
        body = self.rfile.read(length) if length else b''
        env = {
            'PATH': os.environ.get('PATH', '/usr/bin:/bin'),
            'GIT_PROJECT_ROOT': ROOT,
            'GIT_HTTP_EXPORT_ALL': '1',
            'GIT_CONFIG_NOSYSTEM': '1',
            'HOME': ROOT,
            'PATH_INFO': path,
            'QUERY_STRING': query,
            'REQUEST_METHOD': self.command,
            'CONTENT_TYPE': self.headers.get('Content-Type') or '',
            'CONTENT_LENGTH': str(len(body)),
            'REMOTE_USER': user or 'anonymous',
            'REMOTE_ADDR': '127.0.0.1',
        }
        if self.headers.get('Content-Encoding'):
            env['HTTP_CONTENT_ENCODING'] = self.headers['Content-Encoding']
        if self.headers.get('Git-Protocol'):
            env['GIT_PROTOCOL'] = self.headers['Git-Protocol']
        result = subprocess.run(['git', 'http-backend'], input=body, env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        head, _, content = result.stdout.partition(b'\r\n\r\n')
        status = 200
        headers = []
        for line in head.split(b'\r\n'):
            name, _, value = line.decode().partition(':')
            if name.lower() == 'status':
                status = int(value.strip().split()[0])
            elif name:
                headers.append((name, value.strip()))
        self.send_response(status)
        for name, value in headers:
            self.send_header(name, value)
        self.send_header('Content-Length', str(len(content)))
        self.end_headers()
        self.wfile.write(content)


server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(CERT, KEY)
server.socket = context.wrap_socket(server.socket, server_side=True)
print(server.server_address[1], flush=True)
server.serve_forever()
