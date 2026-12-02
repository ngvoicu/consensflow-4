import http.server, json, sys
word, visits, port_file = sys.argv[1], sys.argv[2], sys.argv[3]
class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        with open(visits, "a") as f:
            f.write(self.path + "\t" + self.headers.get("User-Agent", "") + "\n")
        body = ("<!doctype html><title>The word</title><p id=w>(the word comes with the page's script)</p>"
                "<script>document.getElementById('w').textContent = " + json.dumps(word[::-1])
                + ".split('').reverse().join('');</script>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *args):
        pass
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
with open(port_file, "w") as f:
    f.write(str(server.server_address[1]))
server.serve_forever()
