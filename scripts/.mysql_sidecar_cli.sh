#!/usr/bin/env bash
set -Eeuo pipefail
exec docker exec --interactive "$SABIQL_MYSQL_EXPERIMENT_CLIENT" mysql "$@"
