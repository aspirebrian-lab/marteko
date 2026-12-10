#!/usr/bin/env bash
set -euo pipefail

state_dir="${XDG_STATE_HOME:-$HOME/.local/state}/marteko-bench-linux"
label_key="io.marteko.benchmark"
label_value="asp-40"
label="$label_key=$label_value"
pg_name="marteko-bench-linux-postgres"
sql_name="marteko-bench-linux-sqlserver"
mongo_name="marteko-bench-linux-mongodb"
pg_port="${MKBENCH_POSTGRES_PORT:-55432}"
sql_port="${MKBENCH_SQLSERVER_PORT:-51433}"
mongo_port="${MKBENCH_MONGODB_PORT:-37018}"

need_podman() {
    command -v podman >/dev/null || { echo "Install Podman in WSL first: sudo apt install podman" >&2; exit 1; }
}

owned_container() {
    local name="$1" value
    podman container exists "$name" || return 1
    value="$(podman inspect --format "{{ index .Config.Labels \"$label_key\" }}" "$name")"
    [[ "$value" == "$label_value" ]]
}

wait_port() {
    local port="$1" attempt
    for attempt in $(seq 1 180); do
        if timeout 1 bash -c "</dev/tcp/127.0.0.1/$port" >/dev/null 2>&1; then return 0; fi
        sleep 1
    done
    echo "No database answered on local WSL port $port." >&2
    return 1
}

up() {
    need_podman
    mkdir -p "$state_dir"
    chmod 700 "$state_dir"
    if podman ps -aq --filter "label=$label" | grep -q .; then
        echo "ASP-40 containers already exist. Run '$0 status' or '$0 down' first." >&2
        exit 1
    fi

    local pg_password sql_password mongo_password
    pg_password="$(openssl rand -hex 24)"
    sql_password="Mko-$(openssl rand -hex 24)!aA1"
    mongo_password="$(openssl rand -hex 24)"
    openssl rand -base64 756 > "$state_dir/mongo-keyfile"
    chown 999:999 "$state_dir/mongo-keyfile"
    chmod 400 "$state_dir/mongo-keyfile"

    cleanup_failed() {
        local exit_code=$?
        trap - ERR
        local name
        for name in "$pg_name" "$sql_name" "$mongo_name"; do
            if owned_container "$name"; then podman rm -f "$name" >/dev/null || true; fi
        done
        rm -f "$state_dir/addresses.sh" "$state_dir/mongo-keyfile"
        rmdir "$state_dir" 2>/dev/null || true
        exit "$exit_code"
    }
    trap cleanup_failed ERR

    podman run -d --name "$pg_name" --label "$label" \
        -p "127.0.0.1:${pg_port}:5432" \
        -e POSTGRES_USER=bench -e "POSTGRES_PASSWORD=$pg_password" \
        -e POSTGRES_DB=postgres docker.io/library/postgres:17-alpine \
        -c max_connections=700 >/dev/null
    podman run -d --name "$sql_name" --label "$label" \
        -p "127.0.0.1:${sql_port}:1433" \
        -e ACCEPT_EULA=Y -e "MSSQL_SA_PASSWORD=$sql_password" -e MSSQL_PID=Developer \
        mcr.microsoft.com/mssql/server:2022-latest >/dev/null
    podman run -d --name "$mongo_name" --label "$label" --network host \
        -v "$state_dir/mongo-keyfile:/etc/mongo-keyfile:ro" \
        -e MONGO_INITDB_ROOT_USERNAME=bench -e "MONGO_INITDB_ROOT_PASSWORD=$mongo_password" \
        docker.io/library/mongo:9.0 mongod --replSet rs0 --bind_ip 127.0.0.1 \
        --port "$mongo_port" --keyFile /etc/mongo-keyfile >/dev/null

    wait_port "$pg_port"
    wait_port "$sql_port"
    wait_port "$mongo_port"

    podman exec "$mongo_name" mongosh --quiet --port "$mongo_port" \
        --username bench --password "$mongo_password" --authenticationDatabase admin \
        --eval 'try { rs.status(); } catch (_) { rs.initiate({_id:"rs0",members:[{_id:0,host:"127.0.0.1:'"$mongo_port"'"}]}); }' >/dev/null
    for attempt in $(seq 1 60); do
        if podman exec "$mongo_name" mongosh --quiet --port "$mongo_port" \
            --username bench --password "$mongo_password" --authenticationDatabase admin \
            --eval 'quit(rs.status().myState === 1 ? 0 : 1)' >/dev/null 2>&1; then break; fi
        sleep 1
    done
    podman exec "$mongo_name" mongosh --quiet --port "$mongo_port" \
        --username bench --password "$mongo_password" --authenticationDatabase admin \
        --eval 'if (rs.status().myState !== 1) quit(1)' >/dev/null

    cat > "$state_dir/addresses.sh" <<EOF
export BENCH_POSTGRES_ADDRESS='Host=127.0.0.1;Port=$pg_port;Username=bench;Password=$pg_password;Database=bench_marteko'
export BENCH_SQLSERVER_ADDRESS='Server=127.0.0.1,$sql_port;User Id=sa;Password=$sql_password;Database=bench_marteko;TrustServerCertificate=True;Encrypt=False'
export BENCH_MONGODB_ADDRESS='mongodb://bench:$mongo_password@127.0.0.1:$mongo_port/bench_marteko?authSource=admin&replicaSet=rs0'
EOF
    chmod 600 "$state_dir/addresses.sh"
    echo "PostgreSQL 17, SQL Server 2022 and MongoDB 9 are ready on WSL loopback only."
    echo "Connection strings are stored outside Git with mode 600: $state_dir/addresses.sh"
    echo "Load them with: source '$state_dir/addresses.sh'"
}

down() {
    need_podman
    local name
    for name in "$pg_name" "$sql_name" "$mongo_name"; do
        if podman container exists "$name"; then
            if ! owned_container "$name"; then
                echo "Refusing to remove unowned container: $name" >&2
                exit 1
            fi
            podman rm -f "$name" >/dev/null
        fi
    done
    rm -f "$state_dir/addresses.sh" "$state_dir/mongo-keyfile"
    rmdir "$state_dir" 2>/dev/null || true
    echo "Removed only ASP-40 database containers and their local connection file."
}

status() {
    need_podman
    podman ps -a --filter "label=$label" --format '{{.Names}} {{.Status}}'
}

case "${1:-}" in
    up) up ;;
    down) down ;;
    status) status ;;
    *) echo "Usage: $0 {up|status|down}" >&2; exit 2 ;;
esac
