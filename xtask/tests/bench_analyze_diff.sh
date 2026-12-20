#!/usr/bin/env bash
# Run from the repository root while the Deno reference is available.
set -euo pipefail
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
raw="$work/journal.jsonl"
base=1893546000000000
boot=0123456789abcdef0123456789abcdef
actor=11111111-2222-4333-8444-555555555555
logo='/api/v2/organizations/{organization_id}/logo'
control='/api/v2/device/control'

record() {
    local message=$3 ident=${4:-natsume-server}
    if [[ $message != \[* ]]; then
        message=${message//\\/\\\\}
        message=${message//\"/\\\"}
        message="\"$message\""
    fi
    printf '{"__REALTIME_TIMESTAMP":"%s","_PID":%s,"_BOOT_ID":"%s","_HOSTNAME":"host.invalid","__CURSOR":"s=cursor;i=abc123","SYSLOG_IDENTIFIER":"%s","MESSAGE":%s}\n' \
        "$((base + $1))" "$2" "$boot" "$ident" "$message" >> "$raw"
}

completed() {
    record "$1" "$2" " INFO HTTP request completed method=GET route=$3 status=$4 duration_us=$5 ${6:-}"
}

record -2 1 'unrelated' other
record -1 1 'Started unit.' systemd
record 0 100 'INFO server mode running'
record 1 100 'DEBUG database ready'
record 2 100 'TRACE server state ready'
record 3 100 'INFO TLS identity loaded'
record 4 100 'INFO listener bound listen_address="[2001:db8::1]:8443"'
record 5 100 'WARN School logo could not be read organization_id="45" path="/tmp/虚构学校🌕.webp" error="a \"quote\", a \\ slash"'
record 6 100 'INFO graceful shutdown initiated'
record 7 100 'no level, continuation'
record 8 100 'WARN HTTP request rejected route=<unknown> cause="free text" code=AUTH:failed'
record 9 100 'ERROR HTTP request rejected route=<unmatched> status=403 cause=not_allowed'
record 10 100 'WARN HTTP request rejected method=OPTIONS route=/'
record 11 100 'WARN HTTP request rejected'
completed 12 100 "$control" 101 0
completed 13 100 "$logo" 304 00001 "actor_kind=operator actor_id=\"$actor\" actor_id=$actor"
bytes=$(printf ' INFO HTTP request completed http.route="%s" http.request.method=GET http.response.status_code=304 duration_us=25 note="字"' "$logo" |
    od -An -v -tu1 | awk '{for (i=1; i<=NF; i++) {printf "%s%s", sep, $i; sep=","}}')
record 14 100 "[$bytes]"
for i in {1..109}; do
    completed "$((i + 14))" 100 /api/v2/devices 200 "$((i*i%131))"
done
completed 60000000 100 /api/v2/devices 401 1000000000000000000000
completed 60000001 100 "$logo" 200 1000000000000000100
completed 599999998 100 "$control" 101 2
completed 599999999 100 "$control" 101 5
record 600000000 100 'INFO graceful shutdown completed'
record 600000001 1 'Deactivated successfully.' systemd
record 600000002 1 'Stopped unit.' systemd
record 600000003 1 'Consumed 1w 1d 1h 1min 1s 1ms 2us CPU time over 2s wall clock time, 2.5B memory peak.' systemd
record 600000004 1 'Started unit.' systemd
completed 600000004 101 "$control" 101 9
record 600000005 1 'Main process exited.' systemd
record 600000006 1 'Failed with result.' systemd
record 600000007 1 'Consumed 1us CPU time, 9999EiB memory peak.' systemd
record 600000008 102 'INFO listener bound listen_address=host.invalid:65536'
record 600000009 1 'Stopped unit.' systemd
record 600000010 103 'INFO database ready'
record 600000011 1 'Deactivated successfully.' systemd
record 600000012 104 'INFO database ready'
record 600000013 105 'INFO database ready'
boot=abcdefabcdefabcdefabcdefabcdefab
completed 600000014 105 "$logo" 304 3

deno_command=(deno run --frozen --cached-only --no-prompt --allow-read="$work" --allow-write="$work")
analyze() {
    if [[ $version == reference ]]; then
        "${deno_command[@]}" bench/analyze/journald.ts "$@"
    else
        cargo xtask bench analyze "$@"
    fi
}
check_dataset() {
    if [[ $version == reference ]]; then
        "${deno_command[@]}" bench/analyze/check_anonymized.ts "$raw" "$data"
    else
        cargo xtask bench check-anonymized "$raw" "$data"
    fi
}

options=(
    --window 'z_first=2030-01-02T09:00:00.000008+08:00/2030-01-02T01:01:00Z'
    --window 'a-2=2030-01-02T01:00Z/2030-01-02T01:10:00.000004Z'
    --window 'empty=2030-02-01T00:00-03:30/2030-02-01T00:01-03:30'
    --analysis-end '2030-01-02T01:10:00.000004Z'
)
range='2030-01-02T01:00:00.000013Z/2030-01-02T01:01Z'
for version in reference rust; do
    root="$work/$version"
    data="$root/data"
    mkdir -p "$root"
    analyze extract "$raw" --out "$data" > "$root/counts"
    analyze summarize "$data" --out "$data/summary.json" "${options[@]}"
    analyze summarize "$data" --out "$data/default.json"
    analyze series "$data" --out "$data/series" --series-range "$range" "${options[@]}"
    check_dataset > "$root/clean"
    mkdir "$data/nested"
    printf '%s\n' "$actor" 'organization_id="45"' '2001:db8::1' 's=cursor;i=abc123' '\u865a\u6784\u5b66\u6821\ud83c\udf15' |
        gzip -c > "$data/nested/planted.gz"
    status=0
    check_dataset > "$root/hits" || status=$?
    [[ $status == 1 && -s "$root/hits" ]]
    gzip -d "$data/requests.csv.gz" "$data/nested/planted.gz"

    # Force quoted CSV input and output without relaxing extraction's route allowlist.
    quoted="$root/quoted"
    mkdir "$quoted"
    cp "$data/lifecycle.csv" "$quoted/"
    {
        cat "$data/requests.csv"
        printf '%s,p01,INFO,completed,GET,"a,""b""",200,2,,,\r\n' "$((base+16))"
    } | gzip -c > "$quoted/requests.csv.gz"
    analyze series "$quoted" --out "$quoted/series" --series-range "$range"
    gzip -d "$quoted/requests.csv.gz"

    status=0
    analyze summarize "$data" --out "$data/bad.json" --window "all=$range" 2> "$root/invalid" || status=$?
    [[ $status == 1 && ! -e "$data/bad.json" ]]
done
diff -qr "$work/reference" "$work/rust"
echo 'All decompressed datasets, summaries, series and checker results match.'
