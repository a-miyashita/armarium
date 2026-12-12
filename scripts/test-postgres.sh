#!/usr/bin/env bash
# Starts PostgreSQL 17 with TLS for the tests of the `remote` module (local and CI).
#
#   scripts/test-postgres.sh start    # starts the container and writes the CA certificate
#   scripts/test-postgres.sh test     # runs the tests that need the server
#   scripts/test-postgres.sh stop     # removes the container
#
# The server listens only on 127.0.0.1. The password is only for this container.
set -euo pipefail

name=tabellica-test-pg
root=$(cd "$(dirname "$0")/.." && pwd)
export TABELLICA_TEST_PG_PORT=${TABELLICA_TEST_PG_PORT:-55433}
export TABELLICA_TEST_PG_PASSWORD=tabellica-test
export TABELLICA_TEST_PG_CA=$root/target/test-postgres/ca.crt

start() {
  mkdir -p "$(dirname "$TABELLICA_TEST_PG_CA")"
  docker run -d --name "$name" -e POSTGRES_PASSWORD="$TABELLICA_TEST_PG_PASSWORD" \
    -p "127.0.0.1:$TABELLICA_TEST_PG_PORT:5432" postgres:17 bash -c '
      set -e
      mkdir -p /tls && cd /tls
      openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj "/CN=Tabellica test CA" \
        -keyout ca.key -out ca.crt 2>/dev/null
      openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" -keyout server.key -out server.csr 2>/dev/null
      printf "subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n" > ext
      openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 30 \
        -extfile ext -out server.crt 2>/dev/null
      chown postgres server.key && chmod 600 server.key
      exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/tls/server.crt -c ssl_key_file=/tls/server.key
    ' > /dev/null
  # The first start runs a temporary server that listens only on the Unix socket, so test TCP.
  for _ in $(seq 60); do
    if docker exec "$name" pg_isready -q -h 127.0.0.1 -U postgres; then
      docker cp -q "$name:/tls/ca.crt" "$TABELLICA_TEST_PG_CA"
      echo "PostgreSQL is ready on 127.0.0.1:$TABELLICA_TEST_PG_PORT"
      return
    fi
    sleep 1
  done
  docker logs "$name" >&2
  echo "PostgreSQL did not start" >&2
  exit 1
}

case "${1:-}" in
  start) start ;;
  test) cd "$root" && cargo test -p tabellica-core --features remote -- --include-ignored "${@:2}" ;;
  stop) docker rm -f "$name" > /dev/null ;;
  *) echo "usage: $0 start|test|stop" >&2; exit 2 ;;
esac
