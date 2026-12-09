#!/usr/bin/env bash
set -Eeuo pipefail

script_dir="$(cd "$(dirname "$0")" && pwd)"
readonly script_dir
repo_root="$(cd "$script_dir/.." && pwd)"
readonly repo_root
readonly compose_file="$repo_root/compose.yml"
readonly tls_compose_file="$repo_root/compose.mysql-tls.yml"
readonly temp_root="$repo_root/.tmp/mysql"
readonly mysql_image="mysql:8.4.10"
readonly mysql_host="${SABIQL_MYSQL_TEST_HOST:-host.docker.internal}"
mysql_port="${SABIQL_MYSQL_TEST_PORT:-}"
readonly mysql_database="${SABIQL_MYSQL_TEST_DATABASE:-sabiql_test}"
readonly mysql_user="${SABIQL_MYSQL_TEST_USER:-sabiql_test_runner}"
readonly mysql_password="${SABIQL_MYSQL_TEST_PASSWORD:-p a#ss;=\"word}"
readonly cache_miss_user="${SABIQL_MYSQL_TEST_CACHE_MISS_USER:-sabiql_cache_miss_runner}"
readonly cache_miss_password="${SABIQL_MYSQL_TEST_CACHE_MISS_PASSWORD:-sabiql-cache-miss}"
readonly cache_miss_retrieval_user="${SABIQL_MYSQL_TEST_CACHE_MISS_RETRIEVAL_USER:-sabiql_cache_miss_retrieval}"
readonly cache_miss_retrieval_password="${SABIQL_MYSQL_TEST_CACHE_MISS_RETRIEVAL_PASSWORD:-sabiql-cache-miss-retrieval}"
readonly mysql_client_label_key='com.sabiql.mysql.integration'

run_dir=''
run_id=''
temp_dir=''
tls_dir=''
compose_project=''
compose_args=()
repo_hash=''
mysql_host_port=''
mysql_option_file=''
mysql_bin_dir=''
mysql_run_label=''
mysql_client_label=''

create_client_container_label() {
    mysql_run_label="run-${repo_hash}-${run_id}"
    mysql_client_label="${mysql_client_label_key}=${mysql_run_label}"
}

run_compose() {
    docker compose "${compose_args[@]}" "$@"
}

prepare_run() {
    local repo_hash_value

    mkdir -p -- "$temp_root"
    run_dir="$(mktemp -d "$temp_root/run-XXXXXX")"
    run_id="$(basename "$run_dir" | tr '[:upper:]' '[:lower:]')-$$"
    temp_dir="$run_dir"
    tls_dir="$temp_dir/tls"
    repo_hash_value="$(printf '%s' "$repo_root" | cksum | awk '{print $1}')"
    repo_hash="$repo_hash_value"
    compose_project="sabiql-mysql-${repo_hash}-${run_id}"
    compose_args=(
        --project-name "$compose_project"
        --file "$compose_file"
        --file "$tls_compose_file"
    )
    if [[ -n "${SABIQL_MYSQL_TEST_PORT:-}" ]]; then
        mysql_host_port="$SABIQL_MYSQL_TEST_PORT"
    else
        mysql_host_port=0
    fi
    create_client_container_label
    export SABIQL_MYSQL_CONTAINER_LABEL="$mysql_client_label"
    export SABIQL_MYSQL_HOST_PORT="$mysql_host_port"
    export SABIQL_MYSQL_RUN_LABEL="$mysql_run_label"
    export SABIQL_MYSQL_TLS_DIR="$tls_dir"
    export TMPDIR="$temp_dir"
    export RUSTC_WRAPPER=
    if [[ -z "${CARGO_TARGET_DIR:-}" ]]; then
        export CARGO_TARGET_DIR="$temp_dir/cargo-target"
    fi
}

cleanup_client_containers() {
    if [[ -z "$mysql_client_label" ]]; then
        return
    fi

    local container_id
    local container_ids
    local remaining_containers
    if ! container_ids="$(docker ps --all --quiet --filter "label=$mysql_client_label")"; then
        return 1
    fi
    while IFS= read -r container_id; do
        if [[ -n "$container_id" ]]; then
            docker rm --force --volumes "$container_id" >/dev/null 2>&1 || :
        fi
    done <<<"$container_ids"

    if ! remaining_containers="$(docker ps --all --quiet --filter "label=$mysql_client_label")"; then
        return 1
    fi
    [[ -z "$remaining_containers" ]]
}

cleanup() {
    local failed=0

    if ! cleanup_client_containers; then
        printf 'failed to clean up MySQL client containers for %s\n' "$mysql_client_label" >&2
        failed=1
    fi
    if [[ -n "$compose_project" ]] && ! run_compose down --volumes --remove-orphans >/dev/null 2>&1; then
        printf 'failed to clean up MySQL Compose project %s\n' "$compose_project" >&2
        failed=1
    fi
    if [[ -n "$mysql_option_file" ]] && ! rm -f -- "$mysql_option_file"; then
        failed=1
    fi
    if [[ -n "$mysql_bin_dir" ]] && ! rm -rf -- "$mysql_bin_dir"; then
        failed=1
    fi
    if [[ -n "$run_dir" ]] && ! rm -rf -- "$run_dir"; then
        failed=1
    fi
    return "$failed"
}

handle_exit() {
    local status="$1"

    trap - EXIT HUP INT TERM
    if ! cleanup && [[ "$status" == 0 ]]; then
        status=1
    fi
    exit "$status"
}

handle_signal() {
    local status="$1"

    trap - EXIT HUP INT TERM
    if ! cleanup; then
        status=1
    fi
    exit "$status"
}

trap 'handle_exit "$?"' EXIT
trap 'handle_signal 129' HUP
trap 'handle_signal 130' INT
trap 'handle_signal 143' TERM

quote_option_value() {
    local value="$1"
    value="${value//\\/\\\\}"
    value="${value//\"/\\\"}"
    printf '"%s"' "$value"
}

create_option_file() {
    mysql_option_file="$(mktemp "$temp_dir/mysql-option.XXXXXX")"
    chmod 600 "$mysql_option_file"
    {
        printf '%s\n' '[client]'
        printf 'host = %s\n' "$(quote_option_value "$mysql_host")"
        printf 'port = %s\n' "$(quote_option_value "$mysql_port")"
        printf 'user = %s\n' "$(quote_option_value "$mysql_user")"
        printf 'password = %s\n' "$(quote_option_value "$mysql_password")"
        printf 'database = %s\n' "$(quote_option_value "$mysql_database")"
    } >"$mysql_option_file"
}

discover_mysql_port() {
    if [[ "$mysql_host_port" != 0 ]]; then
        return
    fi

    local published_port
    published_port="$(run_compose port mysql 3306)"
    if [[ "$published_port" =~ :([0-9]+)$ ]]; then
        mysql_port="${BASH_REMATCH[1]}"
    else
        printf 'failed to discover the published MySQL port: %s\n' "$published_port" >&2
        return 1
    fi
}

create_tls_material() {
    mkdir -p -- "$tls_dir"
    openssl genrsa -out "$tls_dir/ca-key.pem" 2048 >/dev/null 2>&1
    openssl req -x509 -new -key "$tls_dir/ca-key.pem" -sha256 -days 1 \
        -subj '/CN=sabiql-test-ca' -out "$tls_dir/ca.pem" >/dev/null 2>&1
    openssl genrsa -out "$tls_dir/server-key.pem" 2048 >/dev/null 2>&1
    openssl req -new -key "$tls_dir/server-key.pem" -subj '/CN=localhost' \
        -out "$tls_dir/server.csr" >/dev/null 2>&1
    printf '%s\n' '[v3_server]' 'subjectAltName = DNS:localhost,IP:127.0.0.1' \
        >"$tls_dir/server-ext.cnf"
    openssl x509 -req -in "$tls_dir/server.csr" -CA "$tls_dir/ca.pem" \
        -CAkey "$tls_dir/ca-key.pem" -CAcreateserial -out "$tls_dir/server-cert.pem" \
        -days 1 -sha256 -extfile "$tls_dir/server-ext.cnf" -extensions v3_server \
        >/dev/null 2>&1
    openssl genrsa -out "$tls_dir/client-key.pem" 2048 >/dev/null 2>&1
    openssl req -new -key "$tls_dir/client-key.pem" -subj '/CN=sabiql-client' \
        -out "$tls_dir/client.csr" >/dev/null 2>&1
    openssl x509 -req -in "$tls_dir/client.csr" -CA "$tls_dir/ca.pem" \
        -CAkey "$tls_dir/ca-key.pem" -CAcreateserial -out "$tls_dir/client-cert.pem" \
        -days 1 -sha256 >/dev/null 2>&1
    chmod 644 "$tls_dir"/*.pem
    rm -f -- "$tls_dir/ca-key.pem" "$tls_dir/server.csr" "$tls_dir/server-ext.cnf" \
        "$tls_dir/client.csr" "$tls_dir/ca.srl"
}

create_server_public_key_material() {
    local server_public_key_path
    server_public_key_path="$(run_compose exec -T mysql mysql \
        --protocol=socket \
        --user=root \
        --password=root \
        --batch \
        --raw \
        --skip-column-names \
        --execute="SELECT IF(@@GLOBAL.caching_sha2_password_public_key_path = '', CONCAT(@@GLOBAL.datadir, 'public_key.pem'), IF(LEFT(@@GLOBAL.caching_sha2_password_public_key_path, 1) = '/', @@GLOBAL.caching_sha2_password_public_key_path, CONCAT(@@GLOBAL.datadir, @@GLOBAL.caching_sha2_password_public_key_path)))" \
        | tr -d '\r')"
    if [[ -z "$server_public_key_path" ]]; then
        printf 'MySQL server public key path is empty\n' >&2
        return 1
    fi
    run_compose cp "mysql:$server_public_key_path" "$tls_dir/server-public-key.pem"
    chmod 644 "$tls_dir/server-public-key.pem"
}

reset_cache_miss_accounts() {
    run_compose exec -T mysql mysql \
        --protocol=socket \
        --user=root \
        --password=root \
        --batch \
        --raw \
        --skip-column-names \
        --execute="CREATE USER IF NOT EXISTS '$cache_miss_user'@'%' IDENTIFIED WITH caching_sha2_password BY '$cache_miss_password'; ALTER USER '$cache_miss_user'@'%' IDENTIFIED WITH caching_sha2_password BY '$cache_miss_password'; GRANT SELECT ON \`$mysql_database\`.* TO '$cache_miss_user'@'%'; CREATE USER IF NOT EXISTS '$cache_miss_retrieval_user'@'%' IDENTIFIED WITH caching_sha2_password BY '$cache_miss_retrieval_password'; ALTER USER '$cache_miss_retrieval_user'@'%' IDENTIFIED WITH caching_sha2_password BY '$cache_miss_retrieval_password'; GRANT SELECT ON \`$mysql_database\`.* TO '$cache_miss_retrieval_user'@'%';"
}

install_cli_wrapper() {
    mysql_bin_dir="$(mktemp -d "$temp_dir/mysql-bin.XXXXXX")"
    ln -s "$script_dir/mysql-docker-cli.sh" "$mysql_bin_dir/mysql"
    export PATH="$mysql_bin_dir:$PATH"
    export SABIQL_MYSQL_IMAGE="$mysql_image"

    if [[ "${SABIQL_MYSQL_REUSE_CLIENT_CONTAINER:-}" == 1 ]]; then
        export SABIQL_MYSQL_CLIENT_CONTAINER="$mysql_run_label-client"
        export SABIQL_MYSQL_TEST_MARKER_DIR="$temp_dir/shell-escape-markers"
        mkdir -- "$SABIQL_MYSQL_TEST_MARKER_DIR"

        # Each CLI invocation gets a fresh process and connection. In the run directory, only the
        # shell-escape test marker directory is writable from the client container.
        docker run --detach --read-only --tmpfs /var/lib/mysql:ro --entrypoint sleep \
            --name "$SABIQL_MYSQL_CLIENT_CONTAINER" --label "$mysql_client_label" \
            --add-host=host.docker.internal:host-gateway \
            --volume "$temp_dir:$temp_dir:ro" \
            --volume "$SABIQL_MYSQL_TEST_MARKER_DIR:$SABIQL_MYSQL_TEST_MARKER_DIR" \
            "$mysql_image" infinity >/dev/null
    fi
}

assert_versions() {
    local cli_version
    local server_version
    cli_version="$(mysql --version)"
    case "$cli_version" in
        *'Ver 8.4.10'*) ;;
        *)
            echo "expected Oracle MySQL CLI 8.4.10, got: $cli_version" >&2
            return 1
            ;;
    esac

    server_version="$(mysql \
        --defaults-file="$mysql_option_file" \
        --no-login-paths \
        --protocol=TCP \
        --batch \
        --raw \
        --skip-column-names \
        --binary-mode \
        --skip-reconnect \
        --execute='SELECT VERSION()')"
    case "$server_version" in
        8.4.10*) ;;
        *)
            echo "expected Oracle MySQL server 8.4.10, got: $server_version" >&2
            return 1
            ;;
    esac
}

run_tests() {
    export SABIQL_MYSQL_TEST_HOST="$mysql_host"
    export SABIQL_MYSQL_TEST_PORT="$mysql_port"
    export SABIQL_MYSQL_TEST_DATABASE="$mysql_database"
    export SABIQL_MYSQL_TEST_USER="$mysql_user"
    export SABIQL_MYSQL_TEST_PASSWORD="$mysql_password"
    export SABIQL_MYSQL_TEST_CACHE_MISS_USER="$cache_miss_user"
    export SABIQL_MYSQL_TEST_CACHE_MISS_PASSWORD="$cache_miss_password"
    export SABIQL_MYSQL_TEST_CACHE_MISS_RETRIEVAL_USER="$cache_miss_retrieval_user"
    export SABIQL_MYSQL_TEST_CACHE_MISS_RETRIEVAL_PASSWORD="$cache_miss_retrieval_password"
    export SABIQL_MYSQL_TEST_TLS_DIR="$tls_dir"
    export SABIQL_MYSQL_TEST_SSL_CA="$tls_dir/ca.pem"
    export SABIQL_MYSQL_TEST_SSL_CERT="$tls_dir/client-cert.pem"
    export SABIQL_MYSQL_TEST_SSL_KEY="$tls_dir/client-key.pem"
    export SABIQL_MYSQL_TEST_SERVER_PUBLIC_KEY="$tls_dir/server-public-key.pem"
    export SABIQL_MYSQL_TRANSCRIPT=1
    cargo nextest run -p sabiql-infra --run-ignored ignored-only \
        -E 'test(adapters::mysql::integration_tests)' \
        --test-threads 1 \
        --no-fail-fast \
        --hide-progress-bar
}

case "${1:-test}" in
    test)
        prepare_run
        create_tls_material
        run_compose up --detach --wait mysql
        discover_mysql_port
        create_server_public_key_material
        install_cli_wrapper
        create_option_file
        assert_versions
        reset_cache_miss_accounts
        run_tests
        ;;
    *)
        echo "usage: $0 [test]" >&2
        exit 2
        ;;
esac
