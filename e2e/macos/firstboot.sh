# Appended by run.sh to dockur's own first-boot script (the one that makes the `admin` account), which
# runs as root once, at the first boot of the installed macOS. @KEY@ is the public key of the e2e tests.
# What the tests need: SSH with that key, and a Mac that stays awake. The output goes to dockur's log in the guest,
# /var/log/macos-unattended-firstboot.log (launchd would drop it).
exec >> /var/log/macos-unattended-firstboot.log 2>&1
admin=admin
home=/Users/$admin
# The account is made a moment before: wait until macOS knows it.
for _ in $(seq 120); do id "$admin" > /dev/null 2>&1 && break; sleep 1; done
launchctl enable system/com.openssh.sshd
launchctl bootstrap system /System/Library/LaunchDaemons/ssh.plist || echo "launchctl bootstrap ssh failed (it may be running already)"
install -d -m 755 -o "$admin" -g staff "$home"
pmset -a sleep 0 displaysleep 0 disablesleep 1
# Last, so that a key that works means the block is done.
install -d -m 700 -o "$admin" -g staff "$home/.ssh"
grep -qsF '@KEY@' "$home/.ssh/authorized_keys" || printf '%s\n' '@KEY@' >> "$home/.ssh/authorized_keys"
chown "$admin" "$home/.ssh/authorized_keys"
chmod 600 "$home/.ssh/authorized_keys"
