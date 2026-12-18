# End-to-end tests

The tests in `e2e/macos/tests/` run the real release build of mmate in a macOS VM and check what it does to a
Claude Code app from the outside. They exist because some of what mmate does cannot be seen anywhere else: macOS
keeps a privacy grant (Documents, Chrome's data, Full Disk Access) against the code-signing identity of the app
that asked for it, and only a real macOS says whether the identity of the app mmate installs stays the same
([ADR 0029](adr/0029-a-macos-grant-follows-the-identifier-not-the-hash.md)).

`wrapper.sh` needs nothing but `codesign`, so CI also runs it, on GitHub's own macOS runners (Apple Silicon), against
the mmate every push builds. The VM below adds what a runner cannot: Intel macOS, a macOS version of your choice, and
room for a test that answers a privacy prompt (none does yet). It is local only. [dockur/macos](https://github.com/dockur/macos)
runs macOS in a container, and Apple's licence allows macOS on Apple hardware only, so running it on any other
computer is outside that licence. That is your call to make, and the reason the VM is not in CI.

## How it works

- `e2e/macos/run.sh setup` makes the image once. It builds dockur's image from a pinned `master` commit (the unattended install,
  `MANUAL=N`, is not in a release yet, and needs two workarounds, both marked `TODO` in `run.sh`: macOS 14, because the
  Recovery patch fails on 15 ([dockur/macos#587](https://github.com/dockur/macos/issues/587)), and a Recovery script that
  does not need `cmp` ([#589](https://github.com/dockur/macos/issues/589))), then boots it. macOS downloads itself
  (about 16 GB) and installs without a click. It then stops at Setup Assistant: what dockur stages in Recovery (the
  `admin` account, the skipped Setup Assistant, the first-boot daemon, and a block of ours in
  `e2e/macos/firstboot.sh` that turns SSH on) is not in the installed system
  ([dockur/macos#590](https://github.com/dockur/macos/issues/590)). So the last part is by hand, see
  [Finishing by hand](#finishing-by-hand), and `run.sh finish` does the rest. The install took about three hours
  (once), and the image about 35 GB of disk in `~/.cache/mmate-e2e`. Run again while the VM is installing, `setup` waits for it. It
  refuses to start a stopped one: dockur may boot Recovery again and start the install over (one `docker start` of a
  stopped VM resumed it, once; a `docker restart` erased the disk).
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

`E2E_CACHE`, `E2E_SSH_PORT` (2223) and `E2E_WEB_PORT` (8007) move the image and the two ports.

```sh
mise run e2e-macos             # every test, against the newest release
mise run e2e-macos -- wrapper  # one test
E2E_MMATE=/path/to/mmate mise run e2e-macos
```

The first run needs `e2e/macos/run.sh setup`. The screen tells nothing during the install: dockur runs Recovery
without a display, so the Apple logo and its bar stay put for hours. What the installer is doing is in
`docker exec mmate-e2e tail /dev/shm/installstate/install.log`, and each restart of the guest shows as another
`HANDOFF TO XNU` in `docker logs mmate-e2e`.

Do not `docker restart` the VM while it installs: it did boot Recovery again and start the install over, erasing
the disk. If SSH never comes up, the installer's log says how far it got, and the first boot's log is in the guest, at
`/var/log/macos-unattended-firstboot.log`. The setup gives up after three hours; start over with
`docker rm mmate-e2e; rm -rf ~/.cache/mmate-e2e/macos`.

## Finishing by hand

Until dockur#590 is fixed. In the viewer at <http://localhost:8007>, where each screen takes 5 to 20 seconds to show
and creating the account takes a few minutes. This is what worked on macOS 14.8.9:

1. Country: any one with a US keyboard (Micronesia, say), then Continue twice (languages).
2. Accessibility: Not Now. Data & Privacy: Continue. Migration Assistant: Not Now. Apple ID: Set Up Later, then Skip.
3. Terms and Conditions: Apple's macOS licence. Read it and Agree.
4. Create a Computer Account: full name `admin`, account name `admin`, password `admin` twice.
5. Location Services: Continue, then Don't Use. Time zone: Continue. Analytics: untick, Continue. Screen Time: Set Up
   Later. Look: Continue.
6. When the desktop shows, quit Keyboard Setup Assistant, open Terminal from the Spotlight icon in the menu bar, and
   run `sudo launchctl load -w /system/library/launchdaemons/ssh.plist` (the password is `admin`). The lowercase path
   works because the disk is not case sensitive, and it is the one that types without Shift.

Then `bash e2e/macos/run.sh finish` (the `setup` that is still waiting notices and ends) puts the setup's SSH key on the account, keeps the Mac awake, shuts the VM down and
marks the image as made. The account's password is dockur's default for a throwaway account on a VM that only this
computer can reach (port 2223 is bound to 127.0.0.1).

## Adding a test

Add `e2e/macos/tests/<name>.sh`. It runs in the VM as `admin` with `MMATE` set to the binary under test. Keep
`MMATE_STATE` and `MMATE_CONFIG` in a temporary folder, as `wrapper.sh` does, so a test never touches the account's
own mmate folders. Make an app the test needs from scratch: a stand-in `claude.app` with the bundle id
`com.anthropic.claude-code` is five lines.

## Limitations

- x86_64 only: the OpenCore boot chain dockur uses is Intel. The VM does not test Apple Silicon, but CI does:
  `wrapper.sh` runs on its arm64 macOS runner.
- It tests one macOS version, 14 (`E2E_MACOS`): dockur's unattended install fails on 15, and 13 was not tried, see
  the TODO in `run.sh`.
- No test grants anything through the privacy prompts. They check the identity macOS keeps the grant against, which
  is the part mmate controls.
- dockur's unattended install is new: it is built from a pinned `master` commit until a release has it. Its base image
  (`qemux/qemu-macos`) and the `air-dis` it downloads are not pinned.
- Status: on macOS 14.8.9 the install ran to Setup Assistant by itself (after one stop and `docker start`, see above),
  the hand-finished image booted as a snapshot
  for `run.sh`, and `wrapper.sh` passed in it against the v0.13.3 release. `run.sh finish` ran against that image.
  The first-boot block in `firstboot.sh` has never run, because dockur#590 loses it; nobody has seen the setup end by
  itself.
