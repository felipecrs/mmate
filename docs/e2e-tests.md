# End-to-end tests

The tests in `e2e/macos/tests/` run the real release build of mmate in a macOS VM and check what it does to a
Claude Code app from the outside. They exist because some of what mmate does cannot be seen anywhere else: macOS
keeps a privacy grant (Documents, Chrome's data, Full Disk Access) against the code-signing identity of the app
that asked for it, and only a real macOS says whether the identity of the app mmate installs stays the same
([ADR 0029](adr/0029-a-macos-grant-follows-the-identifier-not-the-hash.md)).

`wrapper.sh` needs nothing but `codesign`, so CI also runs it, on GitHub's own macOS runners (Apple hardware), against
the mmate every push builds. The VM below is for what a runner cannot do, such as a test that answers a privacy
prompt, and it is local only: [dockur/macos](https://github.com/dockur/macos) runs macOS in a container, and Apple's
licence allows macOS on Apple hardware only, so do not run the VM in CI.

## How it works

- `e2e/macos/run.sh setup` makes the image once. It builds dockur's image from `master` (the unattended install,
  `MANUAL=N`, is not in a release yet, and needs two workarounds, both marked `TODO` in `run.sh`: macOS 14, because the
  Recovery patch fails on 15 ([dockur/macos#587](https://github.com/dockur/macos/issues/587)), and a Recovery script that
  does not need `cmp` ([#589](https://github.com/dockur/macos/issues/589))), then boots it. macOS downloads itself
  (about 16 GB), installs, creates the `admin` account and logs in, and nobody clicks. A first-boot block of ours
  (`e2e/macos/firstboot.sh`) is appended to dockur's own first-boot script: it turns SSH on for a key the setup makes
  and keeps the Mac awake. It takes one to three hours and about 35 GB of disk in `~/.cache/mmate-e2e`. Run again while
  the VM is installing, it waits for it. It refuses to start a stopped one: dockur may boot Recovery again and start
  the install over.
- `e2e/macos/run.sh` boots that image with QEMU's `-snapshot`, so whatever a run writes to the disk is thrown away
  and every run starts clean. It waits for SSH, copies in the mmate to test and `tests/`, runs each `tests/*.sh`
  there, and exits with their status. Each test is a shell script that prints `ok: …` or `FAIL: …`.
- The mmate tested is the newest release, or `E2E_MMATE`: a path to an x86_64 macOS binary or to the `.tar.gz` of one
  (a release's, or the artifact of CI's `build` job). So this checks a release, or a build made on a Mac; the default
  does not test your checkout.

## Running them

You need Docker with `/dev/kvm`, 4 GB of RAM for the VM and about 35 GB of disk. In WSL, keep a `wsl.exe` process
open while they run (`wsl.exe --exec sleep infinity`): Docker in WSL stops when the last one ends, and so does the
VM, half way through an install. Watch the VM at <http://localhost:8007>.

```sh
mise run e2e-macos             # every test, against the newest release
mise run e2e-macos -- wrapper  # one test
E2E_MMATE=/path/to/mmate mise run e2e-macos
```

The first run needs `e2e/macos/run.sh setup`. The screen tells nothing during the install: dockur runs Recovery
without a display, so the Apple logo and its bar stay put for hours. What the installer is doing is in
`docker exec mmate-e2e tail /dev/shm/installstate/install.log`, and each restart of the guest shows as another
`HANDOFF TO XNU` in `docker logs mmate-e2e`.

Do not `docker restart` the VM while it installs: dockur boots Recovery again and starts the install over, erasing
the disk. If SSH never comes up, the installer's log says how far it got, and the first boot's log is in the guest, at
`/var/log/macos-unattended-firstboot.log`. The setup gives up after three hours; start over with
`docker rm mmate-e2e; rm -rf ~/.cache/mmate-e2e/macos`.

## Adding a test

Add `e2e/macos/tests/<name>.sh`. It runs in the VM as `admin` with `MMATE` set to the binary under test. Keep
`MMATE_STATE` and `MMATE_CONFIG` in a temporary folder, as `wrapper.sh` does, so a test never touches the account's
own mmate folders. Make an app the test needs from scratch: a stand-in `claude.app` with the bundle id
`com.anthropic.claude-code` is five lines.

## Limitations

- x86_64 only: the OpenCore boot chain dockur uses is Intel. The VM does not test Apple Silicon, but CI does:
  `wrapper.sh` runs on its arm64 macOS runner.
- It tests one macOS version, 14 (`E2E_MACOS`): dockur's unattended install fails on 15 and 13, see the TODO in `run.sh`.
- No test grants anything through the privacy prompts. They check the identity macOS keeps the grant against, which
  is the part mmate controls.
- dockur's unattended install is new: it is built from a pinned `master` commit until a release has it. Its base image
  (`qemux/qemu-macos`) and the `air-dis` it downloads are not pinned.
- Status: `wrapper.sh` was run, and passed, in a macOS 15 VM made by hand (the evidence of ADR 0029). `run.sh setup`
  and the snapshot run have not completed end to end yet.
