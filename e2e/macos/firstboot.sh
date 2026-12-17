# Appended by run.sh to dockur's own first-boot script (the one that makes the `admin` account), which
# runs as root once, at the first boot of the installed macOS. @KEY@ is the harness's public key.
# What the tests need: SSH with that key, sudo without a password, and a Mac that stays awake.
admin=admin
home=/Users/$admin
# The account is made a moment before: wait until macOS knows it.
for _ in $(seq 120); do id "$admin" > /dev/null 2>&1 && break; sleep 1; done
launchctl enable system/com.openssh.sshd
launchctl bootstrap system /System/Library/LaunchDaemons/ssh.plist 2>/dev/null || true
install -d -m 755 -o "$admin" -g staff "$home"
install -d -m 700 -o "$admin" -g staff "$home/.ssh"
printf '%s\n' '@KEY@' >> "$home/.ssh/authorized_keys"
chown "$admin" "$home/.ssh/authorized_keys"
chmod 600 "$home/.ssh/authorized_keys"
printf '%s ALL=(ALL) NOPASSWD: ALL\n' "$admin" > /etc/sudoers.d/mmate-e2e
chmod 440 /etc/sudoers.d/mmate-e2e
pmset -a sleep 0 displaysleep 0 disablesleep 1
