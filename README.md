**English** | [Português (Brasil)](README.pt-BR.md)

# RDP server for the GL.iNet Comet Pro

A small RDP server that runs **inside** the GL.iNet Comet Pro (GL-RM10) KVM, so
you can use the computer attached to it from an RDP client instead of the web
interface. It forwards the H.264 stream the device already produces, without
re-encoding, and sends keyboard and mouse input to `kvmd`, the device's KVM
service.

> [!WARNING]
> **Experimental.** Tested on **a single** Comet Pro (firmware 1.10.3, NLA mode,
> 1080p60). The service runs as **root** and gives full control of the computer
> attached to the Comet. The code has not had an independent security audit.
> [Back up your device](#back-up-the-factory-partition-first) before installing.
> Use at your own risk; there is no warranty.

This is an independent project. It is **not affiliated with or endorsed by
GL.iNet**.

## What works and what doesn't

Confirmed on the device:

- Video (1080p60), keyboard and mouse.
- Pasting text from the client (a link was tested).

Implemented, but **not confirmed**:

- Audio: the server sends it, but playback on the client was not checked.
- TLS mode (NLA is the only mode tried on the device).
- Access over the Comet's Tailscale from outside the home network.
- Added in v0.4.0 and never tried on the device: reconnecting on its own after
  a network drop, the "no signal" screen, adaptive bitrate, `€ ° § ¿` in pasted
  text, Wake-on-LAN, the virtual USB drive and the installer checks.

Not supported:

- Copying from the controlled computer to the client.
- Dragging or pasting files in the RDP client (see
  [Sending files](#sending-files-virtual-drive) for another way).
- Resizing the remote screen to follow the client window: the picture has the
  resolution the controlled computer outputs.
- More than one session at a time.

## Client compatibility

The client must support H.264 (AVC420) over the RDP graphics pipeline. A client
that does not is disconnected.

| Client | Picture | Keyboard and mouse | Pasting text | Notes |
|---|---|---|---|---|
| Windows App on macOS | yes | yes | yes (a link) | NLA. The login has **not been re-confirmed** since the latest security update. |
| `mstsc` (Windows Remote Desktop) | yes | yes | yes | Tried on 25 December 2026. |
| Windows App on Android | **no** | **no** | **no** | It does not accept H.264, so the server disconnects it. |
| Any other client | not tested | not tested | not tested | |

| Device | Status |
|---|---|
| Comet Pro (GL-RM10), firmware 1.10.3 | Tested, on a single unit. |
| Comet Pro, firmware 1.11.0 (in testing by GL.iNet) | Not tested. The installer asks before going on. |
| Other GL.iNet KVM models | Not tested, and not expected to work without changes. |

## Requirements

**On the Comet Pro**

- Firmware 1.10.3 (the only one tested). On any other version the installer
  warns and asks you to type `YES`, or to pass `--aceitar-firmware`.
- SSH access as `root` with your key in `/root/.ssh/authorized_keys`.
- Two-step login turned off: the service cannot complete it.

**On the computer that installs** (tested on macOS only)

- `ssh` and `scp` (the installer uses `scp -O`, available in recent OpenSSH).
- `shasum` or `sha256sum`.
- Only when installing from source: Rust 1.94 or newer via `rustup`, with the
  `aarch64-unknown-linux-musl` target, plus `zig` and `cargo-zigbuild`.

**Linux and Windows:** the scripts are meant to work on Linux and, on Windows,
inside [WSL](https://learn.microsoft.com/windows/wsl/), but **neither has been
tried against a real device**. On Windows, run everything inside the WSL
terminal: keep the files in the Linux file system (for example under `~`, not
under `/mnt/c`) and use an SSH key created inside WSL. PowerShell and `cmd` are
not supported. In the commands below, use `sha256sum` where you see
`shasum -a 256`.

**On the controlled computer**

- 1080p60 output (on the Comet, EDID "1920x1080/ASUS/60Hz").
- If colors look washed out, set the output to full-range RGB (0-255).

## Installation

### From a release (no Rust needed)

Download `comet-pro-rdp-<version>.tar.gz` and its `.sha256` from
[Releases](https://github.com/loez/comet-pro-rdp/releases), then:

```sh
shasum -a 256 -c comet-pro-rdp-<version>.tar.gz.sha256
tar -xzf comet-pro-rdp-<version>.tar.gz && cd comet-pro-rdp-<version>
ssh-copy-id root@<comet-ip>
./deploy/instalar.sh <comet-ip>
```

Back up the device first. Arguments and password prompts are the same as below.

### From source

1. [Back up the `factory` partition](#back-up-the-factory-partition-first).
2. Install the build tools:

   ```sh
   rustup target add aarch64-unknown-linux-musl
   cargo install cargo-zigbuild    # and install zig, e.g. brew install zig
   ```

3. Copy your SSH key to the Comet:

   ```sh
   ssh-copy-id root@<comet-ip>
   ```

4. From the root of this repository, run the installer:

   ```sh
   ./servidor-rdp/deploy/instalar.sh <comet-ip>              # NLA, us-intl keyboard
   ./servidor-rdp/deploy/instalar.sh <comet-ip> nla abnt2    # NLA, ABNT2 keyboard
   ./servidor-rdp/deploy/instalar.sh <comet-ip> --sem-audio    # no audio from the controlled computer
   ./servidor-rdp/deploy/instalar.sh <comet-ip> tls          # TLS mode
   ```

   The script builds a static binary, copies it to the Comet and starts the
   service, which also starts again when the device boots. Its messages are in
   English, or in Portuguese when your system is in Portuguese (`RDP_IDIOMA=en`
   or `pt` forces one). In NLA mode it asks, in this order, for a new RDP
   password (twice, at least 12 characters) and the current Comet `admin`
   password, which is checked on the device before anything changes.

5. In your RDP client, connect to `<comet-ip>` (port 3389). The certificate is
   self-signed, so the client will warn you.

Running the installer again replaces the program and the configuration.

## Updating

To get a new version without typing passwords or losing your settings:

```sh
./deploy/instalar.sh --atualizar <comet-ip>               # from the new release package
./servidor-rdp/deploy/instalar.sh --atualizar <comet-ip>  # from the source tree
```

It replaces only the program and the startup script; the configuration and the
passwords stay as they are. The new files are prepared before the service is
stopped, so a full disk changes nothing; if the new version does not start, or
anything fails along the way, the previous one is started again. If there is no
installation on the device, it says so and changes nothing. `--help` lists the
options.

To go back to the version that was on the device before the last update:

```sh
./deploy/instalar.sh --reverter <comet-ip>               # from the release package
./servidor-rdp/deploy/instalar.sh --reverter <comet-ip>  # from the source tree
```

It restores the program and the startup script kept by the last update or
reinstallation; the configuration and the passwords stay as they are. The
version that was running is kept instead, so running it again switches back, and
it is restored by itself if the older one does not start. If no previous version
was kept, it says so and changes nothing.

Because the configuration is kept, an older version may reject what it does not
know: before going back, remove the `colar` and `zero-delay` lines from
`/etc/kvmd/user/rdp/config` and change `teclado = auto` to `us-intl` or `abnt2`.
Reinstalling without `--atualizar` writes the configuration again, so lines added
by hand are lost.

> [!IMPORTANT]
> **A firmware update of the Comet may erase the installation** (and your SSH
> key). After updating the firmware, check the service (see
> [Troubleshooting](#troubleshooting)). If it is gone, run the installer again;
> `--atualizar` only works if the configuration survived.

## Usage

### Login modes

| Mode | User in the client | Stored on the device |
|---|---|---|
| `nla` (default) | `comet`, with the RDP password | the RDP password and the Comet `admin` password, in files only `root` can read |
| `tls` (not tested) | `admin`, with the Comet password | no password |

On the tested firmware, the Comet `admin` password is also the `root` password.
In NLA mode, reinstall after changing it.

### A second client

There is one session at a time.

- In `nla` mode, a second client that logs in **takes over**: the current one is
  told that another connection replaced it, and keys and mouse buttons it was
  holding are released. A wrong password or an unfinished connection does not
  affect the current session.
- While a session is running, the newcomer has 10 seconds to finish logging in,
  including the time to type the password: save it in the client.
- To stop two auto-reconnecting clients from taking the session from each other,
  the address that just lost it is ignored while it keeps retrying within 5
  seconds, for at most 30 seconds. This also applies to another client on the
  same address. Close the old one, wait a few seconds and connect again.
- In `tls` mode the second client waits until the first one leaves, because the
  password is only checked after the connection has become the session.

### Shortcuts

| Keys | Effect |
|---|---|
| Ctrl+Alt+Insert or Ctrl+Alt+Shift+V | Types the client's copied text on the controlled computer |
| Ctrl+Alt+End | Sends Delete (so you can produce Ctrl+Alt+Del) |

Pasting is simulated typing, not a real clipboard: plain text only, up to
4096 bytes (UTF-8). Longer text is ignored entirely. Only one paste runs at a
time: press the shortcut again to cancel it. Characters that cannot be typed are
left out, and the log says how many. With `us-intl`, `€ ° § ¿` are typed with
AltGr; `abnt2` has `°` and `§`, but no key for `€` or `¿`.

### Paste with Ctrl+V

With `colar = ctrl-v` in `/etc/kvmd/user/rdp/config` (and the service
restarted), Ctrl+V also pastes the text from your computer. The latest copy
wins: if you copied on your computer, the text is typed; if you used Ctrl+C or
Ctrl+X inside the session, Ctrl+V pastes the controlled computer's clipboard.
Copying there with the right mouse button is not noticed.

- What was already copied before you connected does not count for Ctrl+V: paste
  it with Ctrl+Alt+Insert (or Ctrl+Alt+Shift+V), or copy a different text.
- Copying the same text as before again does not count as a new copy, including
  what was already copied when you connected. If Ctrl+V pastes the controlled
  computer's clipboard, use Ctrl+Alt+Insert or copy a different text first.
- Text over 4096 bytes: Ctrl+V pastes nothing, and the log says so. After
  copying an image or a file, which are not transferred, Ctrl+V goes to the
  controlled computer.
- While the text is being typed, Ctrl does not reach the controlled computer and
  keys pressed with it are ignored; Ctrl+V or Ctrl+Alt+Insert cancel.

### Zero delay

On every connection the server turns on the `zero_delay` streamer setting (the
web interface's "low latency first" choice, as opposed to "smooth display"). To
disable it, put `zero-delay = nao` in `/etc/kvmd/user/rdp/config` (the default
is `sim`) and restart the service (`/etc/kvmd/user/scripts/S99rdp restart`).

- It is a device-wide setting: it also applies to the Comet web interface, and
  stays after you disconnect, until the Comet reboots. A choice made in the web
  interface lasts until the next RDP connection.
- Changing the value makes `kvmd` restart the streamer, so the video blinks once.
  It is off on a factory Comet Pro, so expect this on the first connection after
  each boot. An unchanged value does nothing.
- Its effect (latency gained, smoothness lost) has not been measured.
- Older server versions reject the key: remove the line before using
  `--reverter`.

### Keyboard layout

The third argument of the installer tells the server which layout the
**controlled computer** uses. If it does not match, pasted text comes out wrong.

- `us-intl` (installer default): Windows "United States-International".
- `abnt2`: Brazilian ABNT2.
- `auto`: uses the layout your RDP client reports on each connection (Brazilian
  Portuguese: ABNT2; US English: US-International; anything else:
  US-International). It only works if the controlled computer uses the same
  layout as yours.

No other layouts are supported. The same setting applies to text a client sends
as Unicode characters (as some on-screen keyboards do).

### Optional settings

Add them to `/etc/kvmd/user/rdp/config` and restart the service. Older versions
reject keys they do not know: remove these lines before using `--reverter`.

| Line | Default | Effect |
|---|---|---|
| `bitrate-adaptativo = sim` | `nao` | Lowers the video bitrate when the network cannot keep up and raises it again afterwards, never above `bitrate` or below 2000 kbps. The configured value is restored when you disconnect. |
| `aviso-sem-sinal = nao` | `sim` | Turns off the "no video signal" screen, shown when `kvmd` reports no signal and no frame arrives for 3 seconds. |
| `reconectar = nao` | `sim` | Turns off automatic reconnection. With it (NLA mode only), the client reconnects by itself after a network drop instead of showing an error. However, a client that was replaced while its network was down may come back with the saved password and kick out whoever took over; `reconectar = nao` prevents that. |
| `acordar = aa:bb:cc:dd:ee:ff` | none | Sends Wake-on-LAN to these addresses (separated by spaces) when a session starts. The computer must have Wake-on-LAN enabled and be on the Comet's network. |

### Sending files (virtual drive)

`pendrive.sh` puts files in a disc image, sends it to the Comet over SSH and
connects it to the controlled computer as a read-only CD/DVD drive:

```sh
./deploy/pendrive.sh <comet-ip> report.pdf installers/   # from the release package
./deploy/pendrive.sh --ejetar <comet-ip>                 # disconnect and delete
```

From the source tree it is `./servidor-rdp/deploy/pendrive.sh`. It asks for the
Comet `admin` password, needs `hdiutil` (macOS), `xorriso` or `genisoimage`, and
sending replaces whatever the web interface's Virtual Media had connected
(`--ejetar` leaves other media alone). It only goes
from your computer to the controlled one.

### Troubleshooting

On the Comet:

```sh
/etc/kvmd/user/scripts/S99rdp status     # also: restart, stop
cat /tmp/rdp.log
/userdata/rdp/servidor-rdp --version    # installed version
```

`status` shows the server PID, how long it has been up and the last exit code,
and says when the server is in a crash loop (three runs in a row shorter than a
minute). It exits with 0 when the server is running, 1 when the service is
stopped and 3 when the server is down or looping. Its output is in Portuguese.

If the certificate or its key is empty, truncated or does not match, the server
creates a new pair on startup and keeps the old files as `*.pem.invalido`; the
client will ask you to trust the new certificate. A valid pair is never replaced.

Log messages are in Portuguese. The log is lost when the Comet reboots.

- **Disconnects right after connecting:** check the log. Common causes are a
  client without H.264 support or a wrong Comet password stored in NLA mode.
- **No picture:** check that the web interface has not switched the video to
  H.265; the server needs H.264.

## Back up the factory partition first

The `factory` partition holds data unique to your unit (MAC address, serial
number, certificate) and **is not part of the official firmware**. Copy at least
this partition and verify the copy:

```sh
# confirm that mmcblk0p9 is "factory" before copying
ssh root@<comet-ip> 'grep PARTNAME /sys/class/block/mmcblk0p9/uevent'
ssh root@<comet-ip> 'dd if=/dev/mmcblk0p9 bs=64k' > factory.img
# the two checksums must match
ssh root@<comet-ip> 'sha256sum /dev/mmcblk0p9'; shasum -a 256 factory.img
```

The file contains secrets: keep it encrypted and **never publish it**.

## Full backup of the device

Recommended before installing anything. It only **reads** from the Comet and takes
a few minutes on a local network (about 2.5 GB). Close the Web interface first.

Valid for the **RM10 (Comet Pro) on firmware 1.10.3**. Check the first command:
continue only if it prints `4816896` / `factory` and `4818944` / `media`. Other
models and versions may use a different layout.

```sh
mkdir -p comet-backup && cd comet-backup && chmod 700 . && umask 077
IP=<comet-ip>

# 1) check the partition table
ssh root@$IP 'for p in /sys/class/block/mmcblk0p9 /sys/class/block/mmcblk0p10; do cat $p/start; grep PARTNAME $p/uevent; done'

# 2) copy
ssh root@$IP 'sync; dd if=/dev/mmcblk0 bs=1M count=2353' > emmc_start.img
ssh root@$IP 'dd if=/dev/mmcblk0p9 bs=64k' > factory.img
ssh root@$IP 'dd if=/dev/mmcblk0boot0 bs=1M' > boot0.img
ssh root@$IP 'dd if=/dev/mmcblk0boot1 bs=1M' > boot1.img
ssh root@$IP 'tar -C /userdata --exclude=./media -czf - .' > userdata_files.tar.gz

# 3) verify: the first three checksums must match
ssh root@$IP 'sha256sum /dev/mmcblk0p9'; shasum -a 256 factory.img
dd if=emmc_start.img bs=1048576 skip=2352 count=1 2>/dev/null | shasum -a 256
ls -l emmc_start.img          # 2467299328 bytes
tar -tzf userdata_files.tar.gz > /dev/null && echo ok
shasum -a 256 *.img *.tar.gz > SHA256SUMS
```

- `emmc_start.img` holds everything up to the `media` partition: partition table,
  bootloaders, system, data and `factory`.
- `media` (your ISO images, about 27 GB) is not included; copy those files
  separately if you need them.
- `userdata` is in use while being copied, so the file archive complements the raw
  image.
- The files contain passwords, keys and device secrets. Keep them encrypted, keep
  a second copy elsewhere and **never publish them**.
- **Restoring was never tested by this project.** To recover a device, start with
  GL.iNet's official
  [U-Boot recovery](https://docs.gl-inet.com/kvm/en/faq/how_to_unbrick_kvm_via_u-boot/).
  Writing raw images to the eMMC by hand can brick the device. Do not rely on
  Loader mode to read a backup: it can return invalid data without any error.

## Uninstall

From the folder of the release package:

```sh
./deploy/desinstalar.sh --simular <comet-ip>        # dry run
./deploy/desinstalar.sh <comet-ip>                  # asks, then removes
./deploy/desinstalar.sh --sim <comet-ip>            # does not ask
./deploy/desinstalar.sh --remover-chave <comet-ip>  # also removes your SSH key
```

From the source tree, the script is `./servidor-rdp/deploy/desinstalar.sh`, with
the same options.

It stops the server, removes what this project created on the Comet (program,
configuration, passwords, certificate, autostart script, firewall rules,
temporary files) and reports anything left over.

Your SSH key stays unless you pass `--remover-chave`. If it is the only key on
the device, the script warns you and requires typed confirmation; after that,
SSH access is by password only.

Not reverted: `kvmd` settings changed on each connection (mouse mode, WebRTC
video, bitrate, zero delay; reboot the Comet and set them in the web interface, factory
bitrate being 2000 kbps), any EDID you chose, and the keyboard layout of the
controlled computer. Details (in Portuguese):
[servidor-rdp/LEIAME.md](https://github.com/loez/comet-pro-rdp/blob/main/servidor-rdp/LEIAME.md#desinstalar).

## Security

- **Do not expose port 3389 to the Internet.** Use it on your local network or
  over Tailscale. The startup script uses `iptables` to accept only private
  networks and Tailscale.
- In NLA mode, passwords are stored on the device in plain text, readable only by
  `root`. TLS mode stores none.
- The certificate is self-signed, so the client cannot verify the server's
  identity on the first connection.
- Failed logins are rate limited: 5 failures in 10 minutes block an address for
  10 minutes, and 30 in total block everyone. Someone already on your network can
  use this to lock you out for a while. Giving up on a connection before
  sending the password does not count. Connections from an address that are
  still logging in count towards its 5 until they finish.
- Pick a password used nowhere else for RDP.
- Found a vulnerability? Report it privately: see [SECURITY.md](https://github.com/loez/comet-pro-rdp/blob/main/SECURITY.md).

## Known limitations

- In Windows App on macOS, saturated colors look slightly different: it appears
  to decode BT.709 video as BT.601. They are correct in the web interface.
- The time limit for authenticating is 45 seconds, or 10 while a session is
  running. In `tls` mode, an idle connection can hold the only session slot for
  those 45 seconds.
- If the client stays silent for about 2.5 seconds while a key or mouse button is
  held (network stall), everything is released on the controlled computer and
  the session stays open. Keep holding and you have to press again (the client's
  own key repeat does that for ordinary keys). Through a proxy or VPN that
  acknowledges TCP on the client's behalf, the stall is not detected.
- If the client's network drops for more than about 20 to 30 seconds, the session
  is closed and the client has to reconnect (it tries by itself in NLA mode).
- On a link slower than the video bitrate, the picture skips, unless
  `bitrate-adaptativo = sim` is set. With `bitrate` in the configuration, it is
  applied again when the video signal returns, overriding a choice made in the
  web interface.
- A dependency (`picky-krb`) is shipped as a patched copy in
  `servidor-rdp/vendor/` until a fixed version is released.
- If `iptables` is missing or fails, the service still starts, without the filter.

## Development

The source is in [`servidor-rdp/`](https://github.com/loez/comet-pro-rdp/tree/main/servidor-rdp) (Rust). Comments, messages and
script options are in Portuguese. You can run it on macOS without a Comet; this
needs `ffmpeg` (with libx264) and `python3`.

```sh
cd servidor-rdp
export PATH="$(brew --prefix rustup)/bin:$PATH"   # if rustup came from Homebrew
./scripts/gerar-video.sh                          # generates a test video
cargo test
RDP_SENHA='choose-one' cargo run                  # serves it on 127.0.0.1:3389, user comet
./deploy/compilar.sh                              # static aarch64 binary
```

`cargo run -- --help x` lists the options. `examples/memsink_falso.rs` and
`tests/kvmd_falso.py` imitate the device's video source and `kvmd`.

## Acknowledgements

Thanks to the projects and people this one builds on.

**What this server talks to**

- [kvmd](https://github.com/pikvm/kvmd) and [ustreamer](https://github.com/pikvm/ustreamer),
  from the PiKVM project (Maxim Devaev and contributors): the API and the video
  shared-memory protocol.
- [GLKVM](https://github.com/gl-inet/glkvm), GL.iNet's fork that runs on the device.

**Libraries**

- [IronRDP](https://github.com/Devolutions/IronRDP), [picky-rs](https://github.com/Devolutions/picky-rs)
  and [sspi-rs](https://github.com/Devolutions/sspi-rs) (Devolutions)
- [Tokio](https://github.com/tokio-rs/tokio), [Hyper](https://github.com/hyperium/hyper),
  [rustls](https://github.com/rustls/rustls), [rcgen](https://github.com/rustls/rcgen),
  [tokio-tungstenite](https://github.com/snapview/tokio-tungstenite),
  [Serde](https://github.com/serde-rs/json), [tracing](https://github.com/tokio-rs/tracing),
  [anyhow](https://github.com/dtolnay/anyhow) and everything else listed in `Cargo.lock`

**Tools used to build and test**

[Rust](https://www.rust-lang.org), [Zig](https://ziglang.org),
[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild),
[FreeRDP](https://github.com/FreeRDP/FreeRDP), [FFmpeg](https://ffmpeg.org).

**Projects consulted during research**

[glkvm-open](https://github.com/wstock/glkvm-open),
[Rackside-RM10](https://github.com/Rackside-KVM/Rackside-RM10),
[glkvm-firmware](https://github.com/heidrickla/glkvm-firmware),
[pikvm-rdp](https://github.com/diegodox/pikvm-rdp).

**Written with**

Code, tests and documentation were written with [Claude Code](https://claude.com/claude-code),
by Anthropic.

## License

[GPL-3.0-or-later](LICENSE). Copyright (C) 2026 Luiz Mello.
