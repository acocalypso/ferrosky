#!/usr/bin/env bash
set -euo pipefail

# Run against a Ferrosky simulator daemon. Set FERROSKY_TOKEN for authenticated access.
base=${FERROSKY_URL:-http://127.0.0.1:7420}
base=${base%/}
output=${1:-target/m1-curl}
case "$base" in
  http://*) ws_url="ws://${base#http://}/api/v1/ws" ;;
  https://*) ws_url="wss://${base#https://}/api/v1/ws" ;;
  *) printf 'FERROSKY_URL must be an HTTP(S) daemon root URL\n' >&2; exit 2 ;;
esac
for tool in curl jq websocat; do
  command -v "$tool" >/dev/null || { printf 'Missing %s\n' "$tool" >&2; exit 2; }
done

http_auth=()
ws_auth=()
if [[ -n ${FERROSKY_TOKEN:-} ]]; then
  http_auth=(-H "Authorization: Bearer $FERROSKY_TOKEN")
  ws_auth=("--header=Authorization: Bearer $FERROSKY_TOKEN")
fi

api() {
  local path=$1
  shift
  curl --fail-with-body --silent --show-error --max-time 60 \
    ${http_auth[@]+"${http_auth[@]}"} "$base/api/v1$path" "$@"
}

job() {
  local path=$1 method=$2 body=$3 current id state
  local deadline=$((SECONDS + 60))
  current=$(api "$path" -X "$method" -H 'Content-Type: application/json' \
    -H 'Prefer: wait=5' --data "$body")
  id=$(jq -er '.id' <<<"$current")
  while true; do
    state=$(jq -er '.state' <<<"$current")
    case "$state" in
      succeeded) printf '%s\n' "$current"; return ;;
      failed|cancelled) jq -c '{id,state,error}' <<<"$current" >&2; return 1 ;;
      queued|running)
        if (( SECONDS >= deadline )); then
          printf 'Timed out waiting for job %s\n' "$id" >&2
          return 1
        fi
        current=$(api "/jobs/$id" -H 'Prefer: wait=5')
        ;;
      *) printf 'Unknown state %s for job %s\n' "$state" "$id" >&2; return 1 ;;
    esac
  done
}

ws_pid=''
stop_events() {
  if [[ -n $ws_pid ]]; then
    kill "$ws_pid" 2>/dev/null || true
    wait "$ws_pid" 2>/dev/null || true
    ws_pid=''
  fi
}

transcript=$(mktemp -d)
cleanup() {
  stop_events
  rm -f "$transcript/live" "$transcript/replay"
  rmdir "$transcript"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

start_events() {
  local destination=$1 cursor=$2 subscribe
  subscribe=$(jq -cn --argjson cursor "$cursor" \
    '{op:"subscribe",id:"walkthrough",topics:["device.*","job.*","image.*"],resumeAfter:$cursor}')
  websocat -t -n --protocol ferrosky.v1 ${ws_auth[@]+"${ws_auth[@]}"} "$ws_url" \
    >"$destination" <<<"$subscribe" &
  ws_pid=$!
}

wait_for_events() {
  local destination=$1 expression=$2 image_id=${3:-}
  local deadline=$((SECONDS + 25))
  while true; do
    if jq -es 'any(.[]; .op == "gap" or .op == "error")' "$destination" >/dev/null 2>&1; then
      jq -c 'select(.op == "gap" or .op == "error")' "$destination" >&2
      return 1
    fi
    if jq -es --arg image "$image_id" "$expression" "$destination" >/dev/null 2>&1; then
      return
    fi
    if (( SECONDS >= deadline )) || ! kill -0 "$ws_pid" 2>/dev/null; then
      printf 'WebSocket closed or timed out while waiting for events\n' >&2
      return 1
    fi
    sleep 0.1
  done
}

system=$(api '/system/info')
if ! jq -e '.features | index("sim")' <<<"$system" >/dev/null; then
  printf 'Start ferroskyd with --sim before running this walkthrough\n' >&2
  exit 1
fi
jq -r '"Connected to \(.instance.name) on port \(.instance.port)"' <<<"$system"

cursor=$(api '/events?topics=' | jq -er '.lastSeq')
live="$transcript/live"
start_events "$live" "$cursor"
wait_for_events "$live" 'any(.[]; .op == "subscribed")'

camera_connected=$(api '/devices/camera' | jq -c '.connected')
job '/devices/camera/connection' PUT '{"deviceId":"sim:camera"}' >/dev/null
job '/devices/mount/connection' PUT '{"deviceId":"sim:mount"}' >/dev/null
slew=$(api '/devices/mount' | jq -ce '
  (.status.coordinatesJ2000 // .status.coordinates) | select(. != null)
  | {target: (.raDeg += 2 | .raDeg |= if . >= 360 then . - 360 else . end)}')
job '/devices/mount/slew' POST "$slew" >/dev/null
if [[ $camera_connected != true ]]; then
  wait_for_events "$live" 'any(.[]; .topic == "device.state" and .data.connected and .data.kind == "camera")'
fi
wait_for_events "$live" 'any(.[]; .topic == "device.state" and .data.connected and .data.kind == "mount")'
stop_events
jq -c 'select(.topic == "device.state")' "$live"
cursor=$(jq -ser '[.[] | .seq // empty] | max' "$live")

capture=$(job '/imaging/captures' POST '{"exposureS":1,"type":"light","save":true}')
image_id=$(jq -er '.result.imageId' <<<"$capture")
replay="$transcript/replay"
start_events "$replay" "$cursor"
wait_for_events "$replay" 'any(.[]; .topic == "image.captured" and .data.id == $image)
  and any(.[]; .topic == "image.saved" and .data.id == $image)' "$image_id"
stop_events
jq -es --argjson cursor "$cursor" '
  map(.seq // empty) as $seqs
  | ($seqs | all(. > $cursor)) and ($seqs == ($seqs | sort | unique))
' "$replay" >/dev/null
jq -c --arg id "$image_id" 'select(.topic == "image.saved" and .data.id == $id)' "$replay"

mkdir -p "$output"
preview="$output/$image_id.jpg"
fits="$output/$image_id.fits"
api "/images/$image_id/preview?format=jpeg&width=1280" -o "$preview"
api "/images/$image_id/file" -o "$fits"
[[ $(od -An -tx1 -N2 "$preview" | tr -d ' \r\n') == ffd8 ]]
[[ $(head -c 8 "$fits") == 'SIMPLE  ' ]]
printf 'Wrote %s\nWrote %s\n' "$preview" "$fits"
