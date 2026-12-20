#!/bin/bash
# Respond locally to the benchmark controller. Never execute a received script.
set -euo pipefail
test "$#" = 12
test "${*:1:10}" = "-o BatchMode=yes -o StrictHostKeyChecking=yes -o UpdateHostKeys=no -o ForwardAgent=no -o ConnectTimeout=10"
host=${11}
case "$host" in runner@server.invalid|runner@load.invalid) ;; *) exit 2 ;; esac
case "${12}" in
  'printf "ready'*)
    printf 'ready\n'
    count=0
    while read -r tick; do
      test "$tick" = tick
      count=$((count+1))
      date +%s%6N
    done
    test "$count" = 5
    echo "$host clock" >> calls
    ;;
  'bash -se')
    script=$(cat)
    test "${script%%$'\n'*}" = 'set -euo pipefail'
    case "$script" in
      *'sudo -n mktemp -d /run/natsume-bench-bootstrap.'*)
        echo "${BOOTSTRAP_DIRECTORY:-/run/natsume-bench-bootstrap.01234567}" ;;
      *'openssl genpkey'*)
        [[ "$script" == *"$(cat bench/run/bootstrap.exp)"* ]]
        echo helper >> calls ;;
      *'openssl pkey -in'*) echo "${BOOTSTRAP_PUBLIC:-fixture-public-key}" ;;
      *'cat > '*'/bootstrap-public.pem'*)
        [[ "$script" == *fixture-public-key* ]]
        echo public >> calls ;;
      *'rm -f '*'/bootstrap-public.pem'*) echo clear-public >> calls ;;
      *"baseline.tar.gz <<'RESTORE'"*|*"baseline.tar.gz' <<'RESTORE'"*)
        [[ "$script" == *"$(cat bench/run/restore.sh)"* ]]
        echo restore >> calls ;;
      *'--unit=natsume-prepare-loadgen'*)
        echo enrollment >> calls
        echo withheld-transcript >&2
        exit 5 ;;
      *'stop natsume-prepare-loadgen'*) echo stop-enrollment >> calls ;;
      *'stop natsume-bench') echo stop-bench >> calls ;;
      *'--unit=natsume-experiment-sampler'*)
        [[ "$script" == *"$(cat bench/run/sample.sh)"* && "$script" == *'sample.sh 1 9443' ]]
        echo sampler >> calls ;;
      *'--unit=natsume-experiment-loadgen'*)
        [[ "$script" == *'--start-at-unix-us '* && "$script" == *'--scenario '* ]]
        echo launch >> calls
        if test -n "${INTERRUPT:-}"; then kill "-$INTERRUPT" "$PPID"; fi ;;
      *'tail -n 3 '*) echo 'connected=2 devices=2' ;;
      *'date +%s')
        if test -e started; then echo 1893546002
        elif test -e since; then touch started; echo 1893545985
        else touch since; echo 1893545984
        fi ;;
      *'for unit in natsume-experiment-loadgen'*) echo stop-loadgen >> calls ;;
      *'for unit in natsume-experiment-actions natsume-bench'*) echo stop-server >> calls ;;
      *'natsume-server-frame-pointers serve'*) echo frame-pointers >> calls ;;
      *'sha256sum '*) echo fixture-fingerprint ;;
    esac ;;
  'openssl pkeyutl -encrypt '*)
    test "$host" = runner@load.invalid
    printf 'fixture-envelope' ;;
  'sudo -n expect '*)
    test "$host" = runner@server.invalid
    test "$(cat)" = fixture-envelope
    echo relay >> calls
    echo withheld-transcript >&2
    echo withheld-transcript
    exit "${RELAY_STATUS:-0}" ;;
  "sudo -n rm -rf -- '/run/natsume-bench-bootstrap.01234567'") echo clear-private >> calls ;;
  'sudo -n rm -rf '*) echo unexpected-cleanup >> calls; exit 4 ;;
  'sudo -n journalctl '*)
    echo '{"__REALTIME_TIMESTAMP":"1893546000000999","_PID":"100","_BOOT_ID":"0123456789abcdef0123456789abcdef","SYSLOG_IDENTIFIER":"natsume-server","MESSAGE":"INFO HTTP request completed method=GET route=/api/v2/devices status=200 duration_us=25"}' ;;
  *'/resources.csv')
    echo 'ts_us,pid,user_ticks,sys_ticks,ticks_per_second,cpu_user_percent,cpu_sys_percent,rss_bytes,tcp_8443_established'
    echo '1893546000000000,100,0,0,100,,,1000,2'
    echo '1893546001000000,100,10,4,100,10,4,1000,2' ;;
  *'/run/events.csv.gz')
    printf 'ts_us,device,event_kind,latency_us,detail_code\n1893546000500000,a,handshake,100,RESUME\n' | gzip -c ;;
  *'/run/run.json') echo '{"dropped_events":0}' ;;
  *'/loadgen.log') echo 'fixture log' ;;
  *) exit 3 ;;
esac
