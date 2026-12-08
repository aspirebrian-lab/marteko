#!/usr/bin/env bash
# Makes images with `marteko publish`, and uses them with Docker.
set -euo pipefail

step() { echo; echo "== $*"; }
fail() { echo "::error::$*"; docker logs shop 2>&1 | tail -20 || true; exit 1; }
# Waits until the server in the container answers.
ready() {
    for _ in $(seq 100); do
        curl -fs -o /dev/null "$1" && return
        sleep 0.1
    done
    fail "no answer from $1"
}
status() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
at=http://localhost:8080

check_api() {
    docker rm -f shop >/dev/null 2>&1 || true
    docker volume rm shop >/dev/null 2>&1 || true
    docker run -d --name shop -p 8080:8080 -v shop:/data -e MARTEKO_ENV=prd "$@"
    ready $at/api/channels
    curl -fs $at/api/channels; echo
    [ "$(status $at/docs)" = 404 ] || fail "the documentation is open"
    curl -fs -X POST $at/api/join -H 'Content-Type: application/json' \
        -d '{"name":"bo","password":"a long password"}' -c cookies; echo
    curl -fs $at/api/me -b cookies; echo

    step "what is stored stays, and stopping is fast"
    local before=$SECONDS
    docker stop shop
    [ $((SECONDS - before)) -lt 5 ] || fail "it did not stop by itself"
    [ "$(docker inspect -f '{{.State.ExitCode}}' shop)" = 0 ] || fail "it stopped with an error"
    docker start shop
    ready $at/api/channels
    curl -fs $at/api/me -b cookies; echo

    step "HTTPS to another server"
    curl -s --retry 5 --retry-all-errors -f "$at/api/weather?latitude=51.05&longitude=3.72" \
        || echo "::warning::no weather: is Open-Meteo there?"
    echo
    docker rm -f shop
}

step "made on Windows"
docker load -i from-windows/api.tar
check_api api:latest

step "sent to a registry with a password"
mkdir -p auth
docker run --rm --entrypoint htpasswd httpd:2 -Bbn bo 'se"cret' > auth/htpasswd
docker run -d --name registry -p 5000:5000 -v "$PWD/auth:/auth" -e REGISTRY_AUTH=htpasswd \
    -e REGISTRY_AUTH_HTPASSWD_REALM=here -e REGISTRY_AUTH_HTPASSWD_PATH=/auth/htpasswd registry:2
for _ in $(seq 100); do [ "$(status localhost:5000/v2/)" = 401 ] && break; sleep 0.1; done
if marteko publish examples/api to localhost:5000/team/shop:1; then fail "anyone can send"; fi
echo 'se"cret' | docker login localhost:5000 -u bo --password-stdin
marteko publish examples/api to localhost:5000/team/shop:1
docker pull localhost:5000/team/shop:1
check_api localhost:5000/team/shop:1

step "an answer is finished before the server stops"
mkdir -p small
cat > small/small.mko <<'Marteko'
server Small

// Asks a slow server
answer load "/slow"
returns: Text
can fail
    Text found = load "http://localhost:9000/"
        if it fails
            fail error
    return found

// Says hello
answer load "/hello"
returns: Text
    return "hello"
Marteko
cat > slow.py <<'PYTHON'
import http.server, time
class Slow(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        time.sleep(3)
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", "4")
        self.end_headers()
        self.wfile.write(b"late")
http.server.ThreadingHTTPServer(("127.0.0.1", 9000), Slow).serve_forever()
PYTHON
python3 slow.py & slow=$!
marteko publish small/small.mko
docker load -i small/dist/small.tar
docker run -d --name shop --network host --read-only small:latest
ready $at/hello
curl -s $at/slow > answer & asked=$!
sleep 1
docker stop shop
wait $asked || fail "the answer was cut off"
cat answer; echo
grep -q late answer || fail "the answer is not whole"
docker rm -f shop
kill $slow

step "for ARM"
docker run --privileged --rm tonistiigi/binfmt --install arm64
marteko publish small/small.mko --arm
docker load -i small/dist/small.tar
docker run -d --name shop --platform linux/arm64 -p 8080:8080 small:latest
ready $at/hello
curl -fs $at/hello; echo
docker rm -f shop

step "a program that is not a server"
marteko publish examples/hello/hello.mko
docker load -i examples/hello/dist/hello.tar
docker run --rm hello:latest | head -5
docker images | head
