#!/usr/bin/env bash
# The macOS end-to-end tests (docs/e2e-tests.md). Run it in WSL or on Linux with Docker and /dev/kvm.
#
#   e2e/macos/run.sh [TEST...]   run tests/*.sh (or the named ones) in a fresh macOS VM
#   e2e/macos/run.sh setup       make the image: macOS installs itself (one to three hours)
#   e2e/macos/run.sh finish      after Setup Assistant is done by hand (dockur/macos#590): SSH key, no sleep, shut down
#
# The mmate that is tested is E2E_MMATE (an x86_64 macOS binary, or the .tar.gz of one), else the newest release.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cache="${E2E_CACHE:-$HOME/.cache/mmate-e2e}"
image="$cache/macos"
key="$cache/id_ed25519"
name=mmate-e2e
user=admin # the account dockur makes
ssh_port="${E2E_SSH_PORT:-2223}"
web_port="${E2E_WEB_PORT:-8007}"
# TODO: use dockurr/macos once a release after v3.12 has the unattended install (`MANUAL=N`, added by
# https://github.com/dockur/macos/commit/90725f8): it is only on master, so the image is built from it.
dockur_ref=16a5b470cdd601bae8b05b02d748d7edfb36c12e
# TODO: default to 15 once https://github.com/dockur/macos/issues/587 is fixed: the unattended install patches the
# Recovery image and fails on 15 ("Expected exactly one rc.cdrom.sh bootstrap"). Not tried on 13 (#590 was reported there).
version="${E2E_MACOS:-14}"
# The tag names the commit, so a new dockur_ref builds a new image. Not pinned: dockur's base image (qemux/qemu-macos)
# and the air-dis it downloads, which its Dockerfile takes as `latest`.
dockur_image="mmate-macos-unattended:${dockur_ref:0:7}"
built="$image/mmate-e2e-built-$version"

ssh_opts=(-i "$key" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null
    -o LogLevel=ERROR -o ConnectTimeout=5 -o ServerAliveInterval=15 -o BatchMode=yes -o IdentitiesOnly=yes)
vm() { ssh "${ssh_opts[@]}" -p "$ssh_port" "$user@127.0.0.1" "$@"; }

boot() { # boot [docker args...]
    docker run --detach --name "$name" \
        --env VERSION="$version" --env RAM_SIZE=4G --env CPU_CORES=4 --env DISK_SIZE=64G \
        --publish "127.0.0.1:$web_port:8006" --publish "127.0.0.1:$ssh_port:22" \
        --device /dev/kvm --device /dev/net/tun --cap-add NET_ADMIN \
        --volume "$image:/storage" --stop-timeout 120 "$@" "$dockur_image" > /dev/null
}

build_image() {
    docker image inspect "$dockur_image" > /dev/null 2>&1 ||
        docker build --tag "$dockur_image" "https://github.com/dockur/macos.git#$dockur_ref"
}

# Makes the two scripts dockur's image runs inside the VM, and boots the unattended install.
make_vm() {
    build_image
    # dockur's own first-boot script (it makes the `admin` account), then ours.
    {
        echo '#!/bin/bash'
        echo '('
        docker run --rm --entrypoint cat "$dockur_image" /run/install/firstboot/launch.sh | tail -n +2
        echo ')'
        echo 'rc=$?'
        sed "s|@KEY@|$(cat "$key.pub")|" "$here/firstboot.sh"
        echo 'exit $rc'
    } > "$cache/firstboot.sh"
    # TODO: drop this once https://github.com/dockur/macos/issues/589 is fixed: Recovery has no /usr/bin/cmp, which
    # dockur's script checks the staged first-boot files with, and a failed check cancels the install.
    {
        echo '#!/bin/bash'
        cat << 'SH'
same() {
    if [ -x /usr/bin/cmp ]; then /usr/bin/cmp -s "$1" "$2"
    elif [ -x /sbin/md5 ]; then [ "$(/sbin/md5 -q "$1")" = "$(/sbin/md5 -q "$2")" ]
    else [ "$(/usr/bin/wc -c < "$1")" = "$(/usr/bin/wc -c < "$2")" ]
    fi
}
SH
        docker run --rm --entrypoint cat "$dockur_image" /run/install/recovery/launch.sh | tail -n +2 |
            sed 's|/usr/bin/cmp -s|same|g'
    } > "$cache/recovery.sh"
    boot --env MANUAL=N --volume "$cache/firstboot.sh:/run/install/firstboot/launch.sh:ro" \
        --volume "$cache/recovery.sh:/run/install/recovery/launch.sh:ro"
}

setup() {
    mkdir -p "$image"
    [ ! -f "$built" ] || { echo "The image is made. To make it again: rm -rf $image" >&2; exit 0; }
    [ -f "$key" ] || ssh-keygen -q -t ed25519 -N '' -C mmate-e2e -f "$key"
    # Run again while the VM is installing (after the script was interrupted), it is waited for, not made twice.
    # A stopped one is not started again: dockur may boot Recovery again and start the install over, erasing the disk.
    case "$(docker inspect --format '{{.State.Status}}' "$name" 2> /dev/null || true)" in
        running) ;;
        "") make_vm ;;
        *) echo "$name is stopped. Starting it again may start the install over: docker rm $name; rm -rf $image" >&2
            exit 1 ;;
    esac
    echo "macOS installs itself (the viewer, http://localhost:$web_port, shows nothing until it restarts); it ends at Setup Assistant: docs/e2e-tests.md."
    start=$SECONDS
    until vm true 2> /dev/null; do
        [ ! -f "$built" ] || { echo "The image is made (by finish)."; exit 0; }
        [ "$(docker inspect --format '{{.State.Running}}' "$name")" = true ] ||
            { echo "The VM stopped: docker logs $name" >&2; exit 1; }
        (( SECONDS - start < 10800 )) || {
            echo "No SSH after 3 hours. If http://localhost:$web_port shows Setup Assistant, macOS is installed and only" \
                "dockur's first boot was lost (dockur/macos#590): finish it by hand, see docs/e2e-tests.md." \
                "The installer's log: docker exec $name cat /dev/shm/installstate/install.log." >&2
            exit 1
        }
        sleep 20
    done
    echo "Ready after $(( (SECONDS - start) / 60 )) minutes."
    docker stop "$name" > /dev/null
    docker rm "$name" > /dev/null
    touch "$built"
}

# TODO: drop this, and make `setup` end by itself, once https://github.com/dockur/macos/issues/590 is fixed: the
# account, the skipped Setup Assistant and the first-boot daemon dockur stages in Recovery are not in the installed
# system (on macOS 14.8.9 /Library/LaunchDaemons is empty and install.log never mentions them), so the install ends
# at Setup Assistant and nothing turns SSH on. After finishing Setup Assistant by hand (docs/e2e-tests.md) and
# `sudo launchctl load -w /system/library/launchdaemons/ssh.plist` in Terminal, this does the rest over SSH with
# the account's password, which is dockur's default for the throwaway account of this VM.
finish() {
    [ ! -f "$built" ] || { echo "The image is made already: it is not for finish to shut a test VM down." >&2; exit 1; }
    [ "$(docker inspect --format '{{.State.Running}}' "$name" 2> /dev/null)" = true ] ||
        { echo "The VM is not running: finish it while $name is up (docs/e2e-tests.md)." >&2; exit 1; }
    askpass="$(mktemp)"
    trap 'rm -f "$askpass"' EXIT
    printf '#!/bin/sh\necho admin\n' > "$askpass"
    chmod 700 "$askpass"
    SSH_ASKPASS="$askpass" SSH_ASKPASS_REQUIRE=force setsid -w ssh -o StrictHostKeyChecking=no \
        -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=10 -o PreferredAuthentications=password \
        -o PubkeyAuthentication=no -p "$ssh_port" "$user@127.0.0.1" \
        'mkdir -p ~/.ssh && chmod 700 ~/.ssh && touch ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys &&
         k="$(cat)" && { grep -qF "$k" ~/.ssh/authorized_keys || echo "$k" >> ~/.ssh/authorized_keys; }' < "$key.pub"
    vm 'echo admin | sudo -S -p "" pmset -a sleep 0 displaysleep 0 disablesleep 1'
    vm 'echo admin | sudo -S -p "" shutdown -h now' || true
    timeout 180 docker wait "$name" > /dev/null || { echo "The VM did not shut down: docker logs $name" >&2; exit 1; }
    touch "$built"
    docker rm "$name" > /dev/null
    echo "The image is made: run $0"
}

fetch_mmate() {
    if [ -n "${E2E_MMATE:-}" ]; then
        case "$E2E_MMATE" in
            *.tar.gz) tar -xzf "$E2E_MMATE" -C "$work" mmate ;;
            *) cp "$E2E_MMATE" "$work/mmate" ;;
        esac
    else
        curl -fsSL "https://github.com/felipecrs/mmate/releases/latest/download/mmate-x86_64-apple-darwin.tar.gz" |
            tar -xz -C "$work" mmate
    fi
}

run() {
    [ -f "$built" ] || { echo "No image yet for macOS $version: bash $0 setup" >&2; exit 2; }
    docker inspect "$name" > /dev/null 2>&1 &&
        { echo "$name exists (an install, or a run that is still going): docker rm --force $name, if it is not." >&2; exit 2; }
    build_image
    work="$(mktemp -d)"
    trap 'docker rm --force "$name" > /dev/null 2>&1 || true; rm -rf "$work"' EXIT
    fetch_mmate
    # -snapshot: whatever a run writes to the disk is thrown away, so every run starts clean.
    boot --env ARGUMENTS=-snapshot
    echo "Waiting for the VM (http://localhost:$web_port)..."
    for _ in $(seq 120); do
        vm true 2> /dev/null && break
        [ "$(docker inspect --format '{{.State.Running}}' "$name")" = true ] || break
        sleep 5
    done
    vm true || { echo "The VM does not answer on SSH: docker logs $name" >&2; exit 1; }
    vm 'rm -rf e2e && mkdir e2e'
    scp "${ssh_opts[@]}" -P "$ssh_port" -r "$here/tests" "$work/mmate" "$user@127.0.0.1:e2e/" > /dev/null
    status=0
    tests=("$@")
    [ ${#tests[@]} -gt 0 ] || tests=("$here"/tests/*.sh)
    for t in "${tests[@]}"; do
        t="$(basename "${t%.sh}").sh"
        echo "=== $t"
        vm "cd e2e && MMATE=\$PWD/mmate sh tests/$t" || status=1
    done
    exit "$status"
}

case "${1:-}" in
    setup) setup ;;
    finish) finish ;;
    *) run "$@" ;;
esac
