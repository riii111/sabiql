#!/usr/bin/env bash
set -Eeuo pipefail

run_postgres() {
    cargo nextest run -p sabiql --run-ignored ignored-only -E 'test(tests::adapter_postgres)' --show-progress=none &&
    cargo nextest run -p sabiql-infra --run-ignored ignored-only -E 'test(provider_classifies_full_and_light_missing_relations_without_losing_empty_tables)' --show-progress=none &&
    cargo nextest run -p sabiql-infra --run-ignored ignored-only -E 'test(timeout_with_pg_sleep_returns_timeout_error)' --show-progress=none
}

case "$1" in
  current|mysql-only)
    bash scripts/.mysql_experiment.sh
    ;;
  sidecar)
    MYSQL_EXPERIMENT_CLIENT=sidecar bash scripts/.mysql_experiment.sh
    ;;
  overlap)
    gate="$(mktemp -d)"
    MYSQL_BENCHMARK_GATE="$gate" bash scripts/.mysql_experiment.sh > mysql-overlap.log 2>&1 &
    mysql_pid=$!
    pg_status=0
    my_status=0
    run_postgres || pg_status=$?
    touch "$gate/ready"
    wait "$mysql_pid" || my_status=$?
    rm -rf "$gate"
    cat mysql-overlap.log
    ((pg_status == 0 && my_status == 0))
    ;;
  sharded)
    MYSQL_EXPERIMENT_PARTITION=count:1/2 bash scripts/.mysql_experiment.sh > shard-1.log 2>&1 &
    first_pid=$!
    MYSQL_EXPERIMENT_PARTITION=count:2/2 bash scripts/.mysql_experiment.sh > shard-2.log 2>&1 &
    second_pid=$!
    first_status=0
    second_status=0
    wait "$first_pid" || first_status=$?
    wait "$second_pid" || second_status=$?
    cat shard-1.log shard-2.log
    ((first_status == 0 && second_status == 0))
    ;;
esac
