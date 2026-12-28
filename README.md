# vcan-rs

A CAN broker for Windows. It owns your CAN adapters and shares them, together with virtual CAN buses, between any number of programs. Interfaces keep their names (`can0`, `vcan0`) when adapters are unplugged or the computer restarts.

Version 0.1.0 supports GS-USB adapters such as CANable, and virtual interfaces. Linux is planned but not supported yet.

| Program | Purpose |
|---|---|
| `vcan-gui` | Window to bind, start, stop and test interfaces, and to give other CAN tools access |
| `vcand` | The broker. Started by the other programs when needed, and keeps running after they close |
| `vcanctl` | The same from the command line, and sending and printing frames |
| `vcan-gateway` | Access for existing tools such as CANgaroo and SavvyCAN |
| `vcantest` | Loopback test between two adapters, for benches and CI |

## Build

Install Rust 1.95 or newer with the MSVC toolchain, then run:

```powershell
make build
```

This puts all programs in `build`. Keep them in one folder, because they look for each other there. Stop programs that run from `build` before you build again, because Windows locks them.

`make` must be GNU make with a Unix shell, for example from [MSYS2](https://www.msys2.org), whose `usr\bin` folder must be on the search path. Without it, run `cargo build --release` and use the programs in `target\release`.

## Windows installer

```powershell
make win
```

This builds `build\win\vcan-rs-<tag>_<date><time>[+dirty]-setup.exe`, one file with all programs, this guide and the licences. Besides the tools above, it needs NSIS: `pacman -S mingw-w64-ucrt-x86_64-nsis`, with MSYS2's `ucrt64\bin` folder on the search path. The first build takes several minutes.

- **Folder:** the installer proposes `C:\e200-toolchain`. Programs go to `bin`, beside the toolchain, and the rest to `share\vcan-rs`.
- **Start:** open **Virtual CAN Manager** in the Start menu. The search path is not changed, so type the full path for the command-line programs, for example `C:\e200-toolchain\bin\vcanctl status`.
- **Requirements:** 64-bit Windows. No administrator rights and no Visual C++ runtime are needed. The drivers for [USB adapters](#prepare-an-adapter) and for [CANgaroo](#other-can-tools) are not included.
- **Upgrade or uninstall:** first exit the window from its tray icon, then run `vcan-gateway stop` and `vcanctl down`. The installer changes nothing while the programs run. Uninstalling removes only the vcan files, and keeps your settings.
- **Without questions:** `setup.exe /S /D=C:\folder`. The exit code is 2 when the programs are running or the folder cannot be written.
- **Not signed:** Windows may warn about an unknown publisher.

## Prepare an adapter

Windows needs the WinUSB driver for each adapter:

1. Install the driver with [Zadig](https://zadig.akeo.ie). Choose **Options > List All Devices**, then the adapter's **Interface 0**, then **WinUSB**.
2. Leave the firmware upgrade interface (Interface 1) alone.
3. Repeat for every adapter.

If `vcanctl scan` still says that the driver is missing, unplug the adapter and plug it in again.

## First use

In the window: open **USB devices**, choose **Bind…** for each adapter, then **Start** it on the **Dashboard**.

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

`vcan0` and `vcan1` exist from the start and need no hardware. To add more, choose **Add virtual interface…** in the window, or run `vcanctl add-virtual vcan 2 5` for `vcan2` to `vcan5`. They are saved in the configuration.

Settings are stored in `%APPDATA%\vcan-rs\config.toml`, and the log is beside it in `vcand.log`. To use another configuration file, choose **Configuration > Open…** in the window, which remembers it.

## Tray icon

Minimise the window and it moves to the tray, beside the clock. Windows may put new icons behind the **^** arrow. Drag the icon out to keep it visible.

- **Colour:** the strip under "CAN" is green while the broker runs, grey while it does not, and red when an interface is unplugged, bus-off or faulty.
- **Mouse over:** each channel with traffic has its own line with received and sent frames per second, and any errors or lost frames so far. Active channels without traffic share the last line. Windows allows 127 characters, so with many busy channels the rest are counted as "+3 more".
- **Click** to open the window again. Right-click for **Exit**, which closes only the window. The broker and the gateway keep running.

## Loopback test

Wire two adapters to the same bus, with 120 Ω at both ends, and start both interfaces. The test transmits with IDs 0x701 and 0x702, so use it only where those are free.

```powershell
vcantest loopback --bidirectional --report results.json
```

The exit code is 0 when the test passed, 1 when it failed and 2 when it could not run. Reports are written as JSON, CSV or JUnit XML, depending on the file extension.

Only frames that arrive through the opposite adapter count. Latency is measured by the computer and includes both USB transfers.

## Good to know

- **Any program on this computer can transmit** through the broker, also on a real bus. The broker accepts connections from this computer only (port 29536).
- **"Sent" does not mean "received".** It means that the adapter's CAN controller took the frame. Another node may not have acknowledged it.
- **Lost frames in an adapter.** Rarely, an adapter loses a frame without reporting it. The broker counts it under "TX failed" after one second and does not send it again.
- **High load.** On our bench, 240,000 frames at 89% bus load all arrived, but some took up to 0.2 s and 2 were out of order.
- **Priority.** The broker runs at high priority when another program starts it. If you start it yourself, use `start /high vcand` in a command prompt. At normal priority on a fully loaded computer, received frames can be lost.
- **Slow programs** lose the newest frames once their queue is full. The count is shown under "Dropped".
- **Bus-off** restarts after 100 ms. Bind with `--restart-ms 0` to keep the interface off instead.
- **No bridging.** Frames are never forwarded from one interface to another.

## Other CAN tools

While an interface is started, the broker holds its adapter, so other programs cannot open that adapter directly. `vcan-gateway` gives them access through the broker, without changes to the tools.

The window starts the gateway together with the broker. To stop it or start it again, open **CAN tools**. It keeps running after the window closes, and logs to `%APPDATA%\vcan-rs\vcan-gateway.log`. **Attach** and **Detach** plug in and unplug the simulated USB adapters.

From the command line, start it and keep it running:

```powershell
vcan-gateway
```

`vcan-gateway stop` ends it.

If your broker does not use port 29536, add its address to every command, for example `vcan-gateway --broker 127.0.0.1:29600`.

**CANgaroo and other gs_usb tools** see each interface as a USB adapter named `vcan-rs can0`, `vcan-rs vcan0` and so on:

1. Install the [usbip-win2](https://github.com/vadimgrn/usbip-win2) driver once. It is a third-party kernel driver and needs administrator rights.
2. While the gateway runs, choose **Attach all** in the window, or run this in a second terminal:

   ```powershell
   vcan-gateway attach --all
   ```

   To plug in only some, name them: `vcan-gateway attach can0 vcan0`. `detach` unplugs them.
3. Open the tool, or let it search for devices again.

**SavvyCAN** can also connect over the network, with no driver:

| Connection type | Address | Interfaces |
|---|---|---|
| GVRET | `127.0.0.1` | The first four, as buses 0 to 3 |
| GVRET | `127.0.0.2`, `127.0.0.3`, … | The next groups of four |
| socketcand | `127.0.0.1`, port 29537 | One per connection, chosen by name |

For GVRET, physical interfaces come first, then virtual ones. Restart the gateway after adding or removing interfaces, because that can move an interface to another group.

**socketcand** offers every bound adapter and every virtual interface, also those added while the gateway runs. To connect SavvyCAN:

1. Choose **Copy socketcand** beside the interface on the **Dashboard**. This copies, for example, `vcan0@vcan-rs (can://127.0.0.1:29537)`.
2. In SavvyCAN's new connection window, choose **socketcand** and paste it as the bus. Keep the closing bracket, because SavvyCAN reads a wrong port without it.

For tools that ask for the parts separately, the interface is the part before `@`, and the address and port follow `can://`.

**python-can** works best over socketcand, which needs no driver:

```python
bus = can.Bus(interface="socketcand", channel="vcan0", host="127.0.0.1", port=29537)
```

Its `gs_usb` interface needs care on Windows:

- Wait for frames with `recv(None)` only. With usbip-win2 0.9.8.1, a read that times out returns junk, and later frames are damaged. `can.Notifier` and `recv(timeout)` are affected.
- Every simulated adapter has USB address 0, so `bus` and `address` always select the first one, which can be a real bus. Select by `channel=<position>`, then check that `bus.gs_usb.serial_number` is `vcan-rs-<interface>` before sending.

What to expect:

- **Tools can transmit on real buses**, like any other client.
- **Start the interface first.** A stopped interface appears in the tool as bus-off.
- **The bitrate stays as set in the broker.** The gateway logs a warning when a tool asks for another one.
- **One program per simulated adapter.** Several programs can use the same interface over the network.
- **Attach again** after a restart of the computer, the gateway or the broker, and after adding interfaces.
- **CAN FD** frames are skipped for a gs_usb tool that did not enable CAN FD. In SavvyCAN, use GVRET for CAN FD.
- **A fully loaded computer** can delay each frame by about 0.1 s.

## Write a client

Connect to the broker over TCP and send one JSON object per line:

```json
{"version":1,"command":"status"}
{"version":1,"command":"start","interface":"can0"}
```

`open_data` switches the connection to binary frames. The messages are defined in `crates/vcan-protocol`, and `crates/vcan-client` is a blocking Rust client.

## Licence

MIT or Apache-2.0, at your choice.
