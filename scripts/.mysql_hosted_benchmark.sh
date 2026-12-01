#!/usr/bin/env bash
set -Eeuo pipefail

case "$1" in
  current)
    bash scripts/.mysql_experiment.sh
    ;;
  sidecar)
    MYSQL_EXPERIMENT_CLIENT=sidecar bash scripts/.mysql_experiment.sh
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
