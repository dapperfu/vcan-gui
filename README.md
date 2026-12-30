# vcan-rs

vcan-rs simplifies CAN bus management on Windows and Linux. Virtual CAN Manager is the window for that work: bind each adapter to a lasting name, start and stop buses, add virtual interfaces, and give other CAN tools access. A background program, the broker, owns the adapters and shares them, together with the virtual buses, between any number of programs. Interfaces keep their names when adapters are unplugged or the computer restarts.

Version 0.2.0 supports GS-USB adapters such as CANable, and virtual interfaces, on Windows and Linux. On Linux the broker uses the kernel SocketCAN drivers, so `candump`, `cansend` and python-can can open the same `can0` or `vcan0` at the same time. On Windows the same names are shared through the broker, because Windows has no SocketCAN of its own.

![The Linux dashboard of Virtual CAN Manager with two CANable adapters and two virtual buses](docs/screenshots/linux-dashboard.png)

*Linux pictures show two CANable adapters on this bench. Windows pictures show a demo with simulated adapters.*

**Contents:** [Why](#why-vcan-rs) · [How it works](#how-it-works) · [Virtual CAN Manager](#virtual-can-manager) · [Download](#download) · [Build](#build) · [Windows packages](#windows-packages) · [Debian package](#debian-package) · [Prepare an adapter](#prepare-an-adapter) · [First use](#first-use) · [Examples](#examples) · [Use existing tools](#how-existing-tools-see-the-interfaces) · [Tray icon](#tray-icon) · [Loopback test](#loopback-test) · [Good to know](#good-to-know) · [Write a client](#write-a-client)

## Why vcan-rs

Linux has SocketCAN in its kernel: every adapter is a network interface, every program can open it at the same time, and `vcan` gives you a bus without hardware. Windows has no equivalent, and this gets in the way every day:

| Without a broker | With vcan-rs |
|---|---|
| One program opens a GS-USB adapter and locks out all others. To send from a script, you must close the trace window | Every program shares the adapter through the broker |
| A test needs an adapter, a second node and a wired bus | `vcan0` works on any PC, and in CI |
| Which adapter is which depends on the order or the port they were plugged into | `can0` is bound to a USB serial number and stays `can0` |
| Each tool sets the bitrate itself, and a wrong one disturbs a live bus | The bitrate is set once, in the broker. Tools that connect through the gateway cannot change it |
| Each tool needs its own support for each adapter | A tool needs only one protocol that the gateway speaks |

On Linux, SocketCAN already shares the kernel device. vcan-rs still binds each adapter to a serial number, keeps the name when the kernel would otherwise renumber it, and puts the same names, virtual buses and tests in one window. If only one program ever uses your adapter, you do not need vcan-rs.

## How it works

```mermaid
flowchart LR
    savvy[SavvyCAN] -->|socketcand| gateway
    python[python-can] -->|socketcand| gateway
    cangaroo[CANgaroo] -->|simulated USB adapter| gateway
    gateway[vcan-gateway] --> broker
    own[vcan-gui, vcanctl, your client] -->|TCP 29536| broker
    broker[vcand, the broker] --> can0[can0: CANable on USB]
    broker --> vcan0[vcan0: virtual bus]
```

| Program | Purpose |
|---|---|
| `vcan-gui` | Virtual CAN Manager. Bind, start, stop and test interfaces, and give other CAN tools access |
| `vcand` | The broker. Started by the other programs when needed, and keeps running after they close |
| `vcanctl` | The same from the command line, and sending and printing frames |
| `vcan-gateway` | Access for existing tools such as CANgaroo and SavvyCAN |
| `vcantest` | Loopback test between two adapters, for benches and CI |

## Virtual CAN Manager

Virtual CAN Manager is the everyday window for CAN bus management. The same tabs run on Windows and Linux. The broker bar shows whether the broker is running, how many interfaces are up, and how long it has been up. **Start all**, **Stop all** and **Add virtual interface…** sit on the Dashboard.

Each physical interface keeps a name, a state, frame counters, a bitrate and the adapter serial. Each virtual interface is a bus that needs no hardware. **Copy socketcand** copies the address that SavvyCAN and python-can use.

![The Windows dashboard of Virtual CAN Manager with two simulated adapters and two virtual buses](docs/screenshots/dashboard.png)

On Linux the Dashboard lists the same names. Started interfaces are already SocketCAN devices, so a script can open `can0` while the window is still showing its counters. The serial numbers stay with the adapters.

On Windows the second tab is **USB devices**. It lists GS-USB adapters that have the WinUSB driver. On Linux the second tab is **CAN devices**. It lists kernel adapters with serial, current SocketCAN name, USB port and driver, so a bind stays with the adapter.

![The Linux CAN devices tab, with one CANable bound as can0 and a second adapter waiting to be bound](docs/screenshots/linux-can-devices.png)

**CAN tools** starts and stops the gateway. On Windows it also attaches simulated USB adapters for CANgaroo. On Linux it notes that started interfaces are already SocketCAN devices, and the gateway still offers the same names over socketcand.

![The Windows CAN tools tab, with the gateway running and a list of simulated USB adapters](docs/screenshots/can-tools.png)

![The Linux CAN tools tab, with the gateway running and the SocketCAN note](docs/screenshots/linux-can-tools.png)

**Loopback test** sends numbered frames from one named interface to the other. **Log** shows the broker log. Minimise the window and it moves to the tray, as described under [Tray icon](#tray-icon).

## Download

Ready packages for 64-bit Windows and Linux are under [Releases](https://github.com/dapperfu/vcan-gui/releases). The last four builds of each are kept.

- **Windows:** download the `.exe`, start it and choose a folder. Then start `vcan-gui.exe` in the new `vcan-rs` folder. The file is not signed, so Windows may warn about an unknown publisher.
- **Linux:** download the `.deb` and install it with `sudo apt install ./<file>.deb`. It needs Ubuntu 24.04 or another system with glibc 2.39 or newer.

File names tell which source they were built from: the version tag, then the date and the ID of the Git commit. GitHub shows a `.` in place of the `~` in the name of a downloaded file.

To publish a release, set the version in `Cargo.toml`, commit, and push a tag with the same version, for example `v0.2.0`. GitHub Actions then builds both packages. Pushes to `main` are built as a check, without a release.

## Build

Install Rust 1.95 or newer. On Windows use the MSVC toolchain. Then run:

```powershell
make build
```

This puts all programs in `build`. Keep them in one folder, because they look for each other there. Stop programs that run from `build` before you build again, because Windows locks them.

`make` must be GNU make with a Unix shell, for example from [MSYS2](https://www.msys2.org), whose `usr\bin` folder must be on the search path. Without it, run `cargo build --release` and use the programs in `target\release`.

On Linux the same `make build` works. The broker needs permission to manage kernel CAN interfaces. After a local build, either run `vcand` as root or grant the capability:

```sh
sudo setcap cap_net_admin+ep build/vcand
sudo modprobe vcan
```

After changing this guide, run `make docs`. It rebuilds the web version, `docs/index.html`, and needs Python 3.10 or newer. If Python has another name on your computer, use for example `make docs PYTHON=python3`.

## Windows packages

```powershell
make win
```

This builds `build\win\vcan-rs[-tag]~gitYYYYMMDD.commit[.dirty].exe`, a self-extracting archive with all programs, this guide and the licences. Besides the tools above, it needs [7-Zip](https://www.7-zip.org) in its default folder, or `SEVENZIP` set to the path of `7z.exe`. The first build takes several minutes. To extract without questions, run the file with `-y -oC:\folder`.

To upgrade, first exit the window from its tray icon, then run `vcan-gateway stop` and `vcanctl down`, and extract to the same folder. To uninstall, stop the programs in the same way and delete the folder. Your settings are kept.

For an installer with a Start menu entry and an uninstaller, run:

```powershell
make win-installer
```

This builds `build\win\vcan-rs-setup[-tag]~gitYYYYMMDD.commit[.dirty].exe`. Instead of 7-Zip it needs NSIS: `pacman -S mingw-w64-ucrt-x86_64-nsis`, with MSYS2's `ucrt64\bin` folder on the search path.

- **Folder:** the installer proposes `C:\e200-toolchain`. Programs go to `bin`, beside the toolchain, and the rest to `share\vcan-rs`.
- **Start:** open **Virtual CAN Manager** in the Start menu. The search path is not changed, so type the full path for the command-line programs, for example `C:\e200-toolchain\bin\vcanctl status`.
- **Requirements:** 64-bit Windows. No administrator rights and no Visual C++ runtime are needed. The drivers for [USB adapters](#prepare-an-adapter) and for [CANgaroo](#cangaroo-and-other-gs_usb-tools) are not included.
- **Upgrade or uninstall:** first exit the window from its tray icon, then run `vcan-gateway stop` and `vcanctl down`. The installer changes nothing while the programs run. Uninstalling removes only the vcan files, and keeps your settings.
- **Without questions:** `setup.exe /S /D=C:\folder`. The exit code is 2 when the programs are running or the folder cannot be written.
- **Not signed:** Windows may warn about an unknown publisher.

## Debian package

```sh
make deb
```

This builds `build/vcan-rs[-tag]~gitYYYYMMDD.commit[.dirty].deb`. The tag is included only when that exact commit is tagged. Programs go to `/usr/bin`, and Virtual CAN Manager gets a desktop entry. The install script runs `setcap cap_net_admin+ep` on `vcand`.

```sh
sudo apt install ./build/vcan-rs~gitYYYYMMDD.commit.deb
```

Load the virtual CAN module once if it is not already loaded: `sudo modprobe vcan`. `make deb-test` checks the filename rule.

## Prepare an adapter

On Linux the kernel `gs_usb` driver already owns CANable and similar adapters. Leave that driver in place. The broker opens the kernel interface, for example `can0`.

Windows needs the WinUSB driver for each adapter:

1. Install the driver with [Zadig](https://zadig.akeo.ie). Choose **Options > List All Devices**, then the adapter's **Interface 0**, then **WinUSB**.
2. Leave the firmware upgrade interface (Interface 1) alone.
3. Repeat for every adapter.

If `vcanctl scan` still says that the driver is missing, unplug the adapter and plug it in again.

## First use

In the window: open **USB devices** on Windows or **CAN devices** on Linux, choose **Bind…** for each adapter, then **Start** it on the **Dashboard**. Binding only assigns a name. Start the interface afterwards. On Linux a started interface is already a SocketCAN device with that name.

From the command line:

```powershell
vcanctl up
vcanctl scan
vcanctl bind can0 --serial YOUR_SERIAL --bitrate 500000 --autostart
vcanctl start can0
vcanctl dump can0
```

In a second terminal:

```powershell
vcanctl send can0 123#DEADBEEF
```

`vcan0` and `vcan1` exist from the start and need no hardware. To add more, choose **Add virtual interface…** in the window, or run `vcanctl add-virtual vcan 2 5` for `vcan2` to `vcan5`. They are saved in the configuration. On Linux a new virtual interface is a kernel `vcan` device that other SocketCAN programs can open.

![The Windows dialog that adds virtual interfaces](docs/screenshots/add-virtual-interface.png)

![The Linux dialog that adds virtual interfaces](docs/screenshots/linux-add-virtual.png)

Settings are stored in `%APPDATA%\vcan-rs\config.toml` on Windows and in `~/.config/vcan-rs/config.toml` on Linux, unless `XDG_CONFIG_HOME` is set. The log is beside the configuration in `vcand.log`. To use another configuration file, choose **Configuration > Open…** in the window, which remembers it.

## Examples

These start from a running broker (`vcanctl up`). The commands assume that the programs are on the search path. Otherwise type the full path.

### Try it without hardware

Print everything on `vcan0`:

```powershell
vcanctl dump vcan0
```

Send from a second terminal:

```powershell
vcanctl send vcan0 123#DEADBEEF
```

The first terminal shows the time, the interface and the frame:

```text
(1798427115.222065) vcan0 123#DEADBEEF
```

Frames are written as in Linux can-utils:

| Text | Frame |
|---|---|
| `123#DEADBEEF` | Standard identifier, 4 bytes |
| `18FF50E5#0102` | Extended identifier, written with 8 digits |
| `123#R4` | Remote frame, length 4 |
| `123##1AABB` | CAN FD with bitrate switching |

### Watch a bus while a script sends on it

Leave `vcanctl dump can0`, SavvyCAN or both open, and run your script against `can0` at the same time. All of them see the frames. Use `vcanctl status` to see each interface with its counters:

```text
INTERFACE       STATE       BITRATE         RX         TX  ERRORS  DROPPED  DEVICE
can0            UP           500000        100        100       0        0  YOUR_SERIAL
vcan0           UP                -          4          4       0        0
```

### Send and receive from Python

With [python-can](https://python-can.readthedocs.io), while the gateway runs:

```python
import can

with can.Bus(interface="socketcand", channel="vcan0", host="127.0.0.1", port=29537) as bus:
    bus.send(can.Message(arbitration_id=0x123, data=[0xDE, 0xAD], is_extended_id=False))
    print(bus.recv(5))  # The next frame from another program, or None after 5 s
```

On Linux the same interface is also a SocketCAN device:

```python
with can.Bus(interface="socketcan", channel="vcan0") as bus:
    print(bus.recv(5))
```

`candump vcan0` and `cansend vcan0 123#DEADBEEF` work the same way.

A program does not receive its own frames. Send one with `vcanctl send vcan0 321#01` to see it arrive.

### Test in CI without adapters

Two simulated interfaces share a wire in memory. The report says that the result is simulated, so it cannot pass for a hardware test:

```powershell
vcanctl bind sim0 --simulated --serial wire --channel 0
vcanctl bind sim1 --simulated --serial wire --channel 1
vcanctl start-all
vcantest loopback --interface-a sim0 --interface-b sim1 --count 100 --bidirectional --report results.xml
```

`start-all` also starts any real adapter that is bound. On a PC with adapters, start `sim0` and `sim1` by name instead. The bindings are saved. Remove them with `vcanctl unbind sim0` and `vcanctl unbind sim1`.

## How existing tools see the interfaces

Tools do not see the broker itself. `vcan-gateway` presents each interface in forms that they already know, without changes to the tools:

| The tool looks for | It finds | Extra driver |
|---|---|---|
| gs_usb (candleLight) USB adapters | One USB adapter for each attached interface, named `vcan-rs can0`, `vcan-rs vcan0` and so on | [usbip-win2](https://github.com/vadimgrn/usbip-win2) |
| A socketcand server | Every interface by its own name, at `127.0.0.1` port 29537 | None |

Choose by tool:

| Tool | Use | State |
|---|---|---|
| python-can | socketcand | Tested, sending and receiving |
| [SavvyCAN](#savvycan) | socketcand, classic CAN only | Built to match its source code. A full test in the tool is still open |
| [CANgaroo](#cangaroo-and-other-gs_usb-tools) | Simulated USB adapter | Built to match its source code. A full test in the tool is still open |
| CANape and other Vector tools | | Not yet. A link to Vector's virtual channels is in progress |

What a tool does **not** find:

- **SocketCAN sockets on Windows.** Windows has none, and vcan-rs does not add them. A program that opens a Linux `AF_CAN` socket, such as `candump`, needs `vcanctl` or socketcand instead. On Linux those programs open the kernel interface directly.
- **A serial (COM) port, or a PEAK, Kvaser or Vector device.** Tools that support only those cannot connect.
- **The real adapter, while its interface is started, on Windows.** The broker holds it, so opening it directly fails. Choose the `vcan-rs …` adapter or a network connection. On Linux the kernel still shares the SocketCAN device.

### Start the gateway

The window starts the gateway together with the broker. To stop it or start it again, open **CAN tools**. It keeps running after the window closes, and logs to `%APPDATA%\vcan-rs\vcan-gateway.log` on Windows or `~/.config/vcan-rs/vcan-gateway.log` on Linux. On Linux, **CAN tools** also notes that started interfaces are already SocketCAN devices. USB attach stays a Windows path.

From the command line, start it and keep it running:

```powershell
vcan-gateway
```

`vcan-gateway stop` ends it.

If your broker does not use port 29536, add its address to every command, for example `vcan-gateway --broker 127.0.0.1:29600`.

### SavvyCAN

SavvyCAN connects over the network with socketcand, with no driver. The gateway offers every bound adapter and every virtual interface, also those added while the gateway runs.

The gateway announces itself every two seconds on this computer. SavvyCAN then lists all interfaces as one entry, for example `can0,can1,vcan0@vcan-rs (can://127.0.0.1:29537)`, which opens each as its own bus. To connect to only one:

1. Choose **Copy socketcand** beside the interface on the **Dashboard**. This copies, for example, `vcan0@vcan-rs (can://127.0.0.1:29537)`.
2. In SavvyCAN's new connection window, choose **socketcand** and paste it as the bus. Keep the closing bracket, because SavvyCAN reads a wrong port without it.

For tools that ask for the parts separately, the interface is the part before `@`, and the address and port follow `can://`.

### CANgaroo and other gs_usb tools

These see each attached interface as a USB adapter:

1. Install the [usbip-win2](https://github.com/vadimgrn/usbip-win2) driver once. It is a third-party kernel driver and needs administrator rights.
2. While the gateway runs, choose **Attach all** under **CAN tools** in the window, or run this in a second terminal:

   ```powershell
   vcan-gateway attach --all
   ```

   To plug in only some, name them: `vcan-gateway attach can0 vcan0`. **Detach** or `vcan-gateway detach` unplugs them.
3. Open the tool, or let it search for devices again.

To tell simulated adapters from real ones, compare what Windows and the tools report:

| | Simulated adapter |
|---|---|
| Product name | `vcan-rs <interface>`, for example `vcan-rs can0` |
| Serial number | `vcan-rs-<interface>`, for example `vcan-rs-can0` |
| USB id | `1209:2323`. A real CANable often has `1D50:606F` |
| Channels | One |

### python-can

python-can works best over socketcand, which needs no driver. See the [example](#send-and-receive-from-python). `can.detect_available_configs("socketcand")` finds every interface while the gateway runs, up to about 30 with the longest names and more with short ones. Tools built on python-can, such as pycangui, use it to fill their list of ports.

Its `gs_usb` interface needs care on Windows:

- Wait for frames with `recv(None)` only. With usbip-win2 0.9.8.1, a read that times out returns junk, and later frames are damaged. `can.Notifier` and `recv(timeout)` are affected.
- Every simulated adapter has USB address 0, so `bus` and `address` always select the first one, which can be a real bus. Select by `channel=<position>`, then check that `bus.gs_usb.serial_number` is `vcan-rs-<interface>` before sending.

### Your own socketcand client

The protocol is text, so any language with TCP sockets can use it. Lines marked `>` are sent by the client:

```text
  < hi >
> < open vcan0 >
  < ok >
> < rawmode >
  < ok >
> < send 123 4 DE AD BE EF >
  < frame 18FF50E5 1798427116.390496 0102 >
```

The last line is a frame from another program. Only raw mode delivers frames, and text outside `< >` ends the connection.

### What to expect

- **Tools can transmit on real buses**, like any other client.
- **Start the interface first.** A stopped interface appears as a USB adapter that is bus-off. Over socketcand it opens, but carries no frames.
- **The bitrate stays as set in the broker.** The gateway logs a warning when a tool asks for another one.
- **One program per simulated adapter.** Several programs can use the same interface over the network.
- **Attach again** after a restart of the computer, the gateway or the broker, and after adding interfaces.
- **CAN FD** frames are skipped for a gs_usb tool that did not enable CAN FD. SavvyCAN does not support CAN FD over socketcand, so it does not show these frames.
- **A fully loaded computer** can delay each frame by about 0.1 s.

## Tray icon

Minimise the window and it moves to the tray, beside the clock. Windows may put new icons behind the **^** arrow. Drag the icon out to keep it visible.

- **Colour:** the strip under "CAN" is green while the broker runs, grey while it does not, and red when an interface is unplugged, bus-off or faulty.
- **Mouse over:** each channel with traffic has its own line with received and sent frames per second, and any errors or lost frames so far. Active channels without traffic share the last line. Windows allows 127 characters, so with many busy channels the rest are counted as "+3 more".
- **Click** to open the window again. Right-click for **Exit**, which closes only the window. The broker and the gateway keep running.

## Loopback test

Wire two adapters to the same bus, with 120 Ω at both ends, and start both interfaces. The test transmits with IDs 0x701 and 0x702, so use it only where those are free. The same form is on the **Loopback test** tab of Virtual CAN Manager.

```powershell
vcantest loopback --bidirectional --report results.json
```

The exit code is 0 when the test passed, 1 when it failed and 2 when it could not run. Reports are written as JSON, CSV or JUnit XML, depending on the file extension.

Only frames that arrive through the opposite adapter count. Latency is measured by the computer and includes both USB transfers.

![A passed loopback test between simulated can0 and can1 on Windows](docs/screenshots/loopback-test.png)

![The Linux loopback test form, set to send between can0 and can1](docs/screenshots/linux-loopback.png)

## Good to know

- **Any program on this computer can transmit** through the broker, also on a real bus. The broker accepts connections from this computer only (port 29536). On Linux, any program that can open the SocketCAN device can also transmit.
- **The Linux broker needs `CAP_NET_ADMIN`.** Without it, start fails with a clear error. The Debian package sets that capability on `vcand`. For a local build, use `setcap` as shown under [Build](#build).
- **"Sent" does not mean "received".** It means that the adapter's CAN controller took the frame. Another node may not have acknowledged it.
- **Lost frames in an adapter.** Rarely, an adapter loses a frame without reporting it. The broker counts it under "TX failed" after one second and does not send it again.
- **High load.** On our bench, 240,000 frames at 89% bus load all arrived, but some took up to 0.2 s and 2 were out of order.
- **Priority.** The broker runs at high priority when another program starts it. If you start it yourself, use `start /high vcand` in a command prompt. At normal priority on a fully loaded computer, received frames can be lost.
- **Slow programs** lose the newest frames once their queue is full. The count is shown under "Dropped".
- **Bus-off** restarts after 100 ms. Bind with `--restart-ms 0` to keep the interface off instead.
- **No bridging.** Frames are never forwarded from one interface to another.

## Write a client

Connect to the broker over TCP and send one JSON object per line:

```json
{"version":1,"command":"status"}
{"version":1,"command":"start","interface":"can0"}
```

`open_data` switches the connection to binary frames. The messages are defined in `crates/vcan-protocol`, and `crates/vcan-client` is a blocking Rust client.

## Licence

MIT or Apache-2.0, at your choice.
