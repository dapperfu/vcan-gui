# Linux GUI and SocketCAN broker

The Windows stack already runs a userspace broker. On this Linux machine the kernel already exposes the two CANable adapters as `can0` and `can1` (`gs_usb`, currently DOWN). The GUI does not compile here because `tray-icon` has no Linux backend. Linux tools such as `candump` and pycan's `socketcan` backend need real kernel interfaces, which the broker does not create today.

## Decisions

- Native SocketCAN **and** the existing socketcand gateway.
- Hardware through the kernel drivers. Do not detach `gs_usb`.
- Adding a virtual interface creates a kernel `vcan` device with that name.
- The broker needs `CAP_NET_ADMIN`. Missing permission is a clear error.
- Bind by USB serial (or port). On start, rename the kernel device to the bound name.
- Interface Stop keeps the bound name. Unbind or broker exit restores the original kernel name.
- Broker stop brings down interfaces it started and deletes `vcan` devices it created.
- Linux devices tab lists kernel CAN adapters, not a USB scan.
- Full stack: GUI, broker, `vcanctl`, gateway, tests, README, and a `.deb`.
- CAN tools keeps gateway start/stop and Copy socketcand. USB attach is replaced by a SocketCAN note.
- Two adapters are present on this machine for hardware checks.

## Architecture

```mermaid
flowchart LR
    gui[vcan-gui]
    cli[vcanctl]
    pySock[pycan_socketcan]
    dump[candump]
    pyCand[pycan_socketcand]
    gw[vcan-gateway]
    broker[vcand]
    kern["kernel can0 vcan0"]

    gui --> broker
    cli --> broker
    pyCand --> gw
    gw --> broker
    broker --> kern
    pySock --> kern
    dump --> kern
```

The GUI stays a broker client, as on Windows. On Linux the broker is also a SocketCAN participant: it configures, renames, and opens the kernel interface, then bridges frames between the broker bus and that interface. Native tools open the same kernel device. They do not need the broker protocol.

Windows keeps GS-USB over WinUSB and in-memory virtual buses. Linux code is `cfg(target_os = "linux")`. A Windows config with `backend = "gs_usb"` still binds on Linux by matching the same USB serial to the kernel adapter.

## SocketCAN backend

Add crate `crates/vcan-socketcan`:

- List `ARPHRD_CAN` devices from sysfs. Skip kernel `vcan` devices on the bind list. Read serial, USB path, driver, and current name (`ID_SERIAL_SHORT`, `ID_PATH`).
- Create/delete `vcan`, rename, set bitrate/FD/listen-only/restart-ms, bring up/down. Use netlink (`rtnetlink` or equivalent). Workspace `unsafe_code = "forbid"` stays; unsafe remains in dependencies.
- Open a raw CAN socket, classic and FD. Leave `CAN_RAW_RECV_OWN_MSGS` off so the broker does not treat its own TX as RX.
- Map socket frames to `CanFrame` and the existing `Link` events, including bus-off and adapter loss.

Broker changes in `crates/vcan-broker`:

- `BackendKind` gains `socket_can`. Linux scan uses the new crate instead of `vcan_gs_usb::list`.
- Physical start: resolve serial, fail if the bound name is taken by another device, bring down, rename, set timing, bring up, open the socket, supervise reconnect as today.
- Virtual start on Linux: create the kernel `vcan` if missing, bring it up, open a socket, and give the interface a `Link`. Windows virtual buses stay in-memory.
- Bridge: broker TX is written to the kernel socket and published on the broker `Bus`. Kernel RX is published on the Bus. Do not write Bus RX back to the kernel.
- Track original names and which `vcan` devices this broker created, so stop/unbind/shutdown can restore and delete correctly.
- If `CAP_NET_ADMIN` or the `vcan` module is missing, return an error the GUI can show. Do not fall back to a userspace-only bus on Linux.

Identity stays strict: `device::resolve` still refuses a missing or ambiguous match. Extend `DeviceInfo` with optional kernel name and driver, defaulted so old clients still parse.

## GUI and other programs

- `applications/vcan-gui`: enable a Linux tray backend (`ksni`, so left-click and tooltips work). On Linux, rename the tab to CAN devices, list kernel adapters, hide usbip attach, and state that started interfaces are already SocketCAN devices.
- `crates/vcan-client/src/launch.rs`: put `vcand` in its own process group on Unix so it outlives the GUI.
- `vcanctl scan` lists kernel adapters on Linux.
- Gateway USB/IP can keep listening; the Linux GUI will not attach simulated USB adapters.
- README: Linux is supported. Document SocketCAN names, `CAP_NET_ADMIN`/`setcap`, `vcan` module, pycan `interface="socketcan"`, and `.deb` install. Rebuild `docs/index.html` with `make docs`.

## Packaging

Add `make deb` that builds `vcan-rs[-tag]~gitYYYYMMDD.commit[.dirty].deb` per the Debian filename rule. Programs in `/usr/bin`, desktop entry for Virtual CAN Manager, postinst `setcap cap_net_admin+ep` on `vcand`. Automated tests cover the four filename rows, ancestor-tag rejection, multiple tags on one commit, and missing Git metadata.

## Verification

This machine already has `can0`/`can1` (CANable serials `0049001D4E56511720373434` and `006D003C4D4D501020383834`), `candump`/`cansend`, `vcan.ko`, passwordless sudo, and `DISPLAY=:0`.

- `cargo test --workspace` on Linux, including GUI kittest.
- Kernel `vcan`: create, candump sees broker TX, broker sees cansend, pycan/`socketcan` if installed.
- Hardware: bind both adapters, start at 500 kbit/s, loopback with `vcantest` if the bus is wired.
- GUI: same tabs and bind/start/stop/add-virtual flow as Windows, plus SocketCAN visibility.
- Confirm Windows behaviour is unchanged in the Windows-only paths.

## Out of scope

- Direct USB GS-USB on Linux.
- Vector XL on Linux.
- Changing the Windows installer.

## TODO

- [x] T01 Add vcan-socketcan: list kernel CAN adapters, netlink create/rename/up/down/bitrate, raw socket Link
- [x] T02 Broker uses SocketCAN on Linux: bind by serial, rename on start, kernel vcan, frame bridge, restore/cleanup, CAP_NET_ADMIN errors
- [x] T03 Make vcan-gui compile and match Windows on Linux: tray, CAN devices tab, SocketCAN CAN-tools note
- [x] T04 Linux scan in vcanctl, Unix broker detach, keep socketcand gateway
- [ ] T05 Linux tests for vcan bridge and, if the bus is wired, two-adapter loopback
- [ ] T06 Debian package with provenance filename tests, README and docs for Linux SocketCAN
