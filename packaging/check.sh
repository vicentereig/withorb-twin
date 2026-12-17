#!/usr/bin/env bash
# Run after building the service and client targets. No pulls during replay.
set -euo pipefail
cd "$(dirname "$0")/.."
layout=${1:?expected runner or dns}
case "$layout" in runner|dns) ;; *) exit 2 ;; esac
image=orb-twin:0.1.0
client=orb-twin-probe:0.1.0
snapshot=c79c868156ccbef9c16950943b2b5725cf122456bd0e6d0631b1741d00c6c092
fingerprint=8ac7d6874b8dcb681b62ee225aaed5cf4112d06fbfc81eb404c765bf66b4ca92
work=$(mktemp -d)
service=
extract=
network=
cleanup() {
    if [[ -n $service ]]; then docker rm -f "$service" >/dev/null; fi
    if [[ -n $extract ]]; then docker rm "$extract" >/dev/null; fi
    if [[ -n $network ]]; then docker network rm "$network" >/dev/null; fi
    rm -f "$work/probe" "$work/rejected"
    rmdir "$work"
}
trap cleanup EXIT
safe=(--pull=never --read-only --cap-drop=ALL --security-opt=no-new-privileges)
if docker run --rm "${safe[@]}" --network none "$image" --snapshot wrong >"$work/rejected" 2>&1; then
    echo "Service accepted a mismatched snapshot" >&2
    exit 1
fi
grep -Fx '{"error":"Snapshot digest mismatch","ready":false}' "$work/rejected"
extract=$(docker create --pull=never --network none "$client")
docker cp "$extract:/probe" "$work/probe"
chmod 755 "$work/probe"

if [[ $layout == dns ]]; then
    network=$(docker network create --internal "orb-$(basename "$work")")
    connection=(--network "$network" --network-alias twin)
    url=http://twin:8081/v1
else
    connection=(-p 127.0.0.1::8081)
fi

service=$(docker run -d "${safe[@]}" "${connection[@]}" --tmpfs /tmp:rw,noexec,nosuid,size=64m \
    --mount "type=bind,src=$work/probe,dst=/probe,readonly" "$image" \
    --port 8080 --control /tmp/private --snapshot "$snapshot" --fingerprint "$fingerprint")
deadline=$((SECONDS+30))
until docker logs "$service" 2>&1 | grep -q '"ready":true'; do
    if (( SECONDS >= deadline )) || [[ $(docker inspect -f '{{.State.Running}}' "$service") != true ]]; then
        docker logs "$service"
        exit 1
    fi
    sleep 0.2
done
if [[ $layout == runner ]]; then
    url="http://$(docker port "$service" 8081/tcp)/v1"
fi
echo "Checking $layout through $url"
docker exec -d "$service" relay
flags=(--ignored --exact image_phase --nocapture)
private_phase() {
    docker exec -e "PHASE=$1" "$service" /probe "${flags[@]}"
}
public_phase() {
    if [[ $layout == dns ]]; then
        docker run --rm "${safe[@]}" --network "$network" -e "TWIN_URL=$url" -e "PHASE=$1" "$client" "${flags[@]}"
    elif [[ $(uname -s) == Linux ]]; then
        PHASE=$1 TWIN_URL=$url "$work/probe" "${flags[@]}"
    else
        PHASE=$1 TWIN_URL=$url cargo test --frozen --test packaging -- "${flags[@]}"
    fi
}
# libtest exits zero if a renamed test no longer matches the filter.
run_phase() {
    "$@" | awk '{ print } /^test result: ok[.] 1 passed;/ { ran=1 } END { exit !ran }'
}
run_phase private_phase initialize
run_phase public_phase setup
for source in http jsonl csv; do
    echo "Checking $source"
    run_phase private_phase "$source"
    run_phase public_phase verify
done
