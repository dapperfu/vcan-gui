# Native access for CANgaroo and SavvyCAN

Existing CAN tools reach broker interfaces through protocols they already support, without changes to the tools.

## Decisions

| # | Question | Answer |
|---:|---|---|
| 1 | CANgaroo on Windows | Simulated gs_usb adapters, which every gs_usb tool can use. Changed during the Build from a PCAN-Basic DLL |
| 2 | SavvyCAN | GVRET over TCP, and socketcand |
| 3 | Workspace | Same folder as the v0.1.0 Build. New crates only |
| 4 | Test tools | CANgaroo 0.7.2 and SavvyCAN V243_2, unpacked outside the project |
| 5 | Transmitting on physical interfaces | Allowed, with the same rules as any broker client |
| 6 | Tool asks for another bitrate | The broker's bitrate stays and the mismatch is logged |
| 7 | Tool opens a stopped interface | It is shown as bus-off and is not started |
| 8 | Interfaces offered | All of them, physical first |
| 9 | Network server | Separate program |
| 10 | Real PEAK adapters | Not affected. No tool file is replaced |
| 11 | Installation | The user approves and installs the usbip-win2 driver. A command attaches an adapter |
| 12 | CAN FD | Where the tool supports it. Otherwise FD frames are skipped and counted |

## Findings

Read in the tools' sources on 2026-12-26.

- CANgaroo has a network driver, CANblaster, whose send function does nothing. Its SLCAN driver lists only ports with known USB ids. Its candle driver sends and receives.
- CANgaroo and SavvyCAN find gs_usb adapters by the interface GUID `{c15b4308-04d3-11e6-b3ea-6057189e6443}`, not by USB id. Both open an adapter exclusively.
- SavvyCAN's gs_usb driver is Classical CAN only. CANgaroo's supports CAN FD and shows a sent frame when the adapter echoes it.
- SavvyCAN connects to GVRET on port 23, which it does not let the user change, and masks the bus to 2 bits when it sends.
- SavvyCAN accepts a socketcand greeting only when `< hi >` arrives alone. It treats identifiers up to 0x7FF as standard.
- SavvyCAN lists servers that announce themselves on UDP 17222 (GVRET) and 42000 (socketcand).

## Design

- **`applications/vcan-gateway`:** serves GVRET and socketcand, and emulates gs_usb adapters. Each tool connection is one broker client, so broker rules apply unchanged.
- **USB:** the gateway is a USB/IP server at `127.0.0.1:3240`. The usbip-win2 driver connects to it and presents each device to Windows as real USB hardware.
- **Adapters:** one for each interface, with one channel. The USB/IP bus id is the interface name.
- **USB id:** `1209:2323`, a registered candleLight id. The common `1D50:606F` may already be tied to another driver on a PC with real adapters.
- **WinUSB:** Microsoft OS descriptors select it and set the GUID, so no INF file is needed.
- **Echo:** a sent frame is echoed after the broker transmitted it. A frame that fails is not echoed.
- **One program per adapter:** a USB rule. SavvyCAN can use GVRET while CANgaroo uses the adapter.
- **Order:** physical interfaces, then virtual ones, each in natural order (`vcan2` before `vcan10`).
- **GVRET:** group N of 4 interfaces is served at `127.0.0.N`, port 23.
- **socketcand:** `127.0.0.1:29537`. Raw mode only.
- **Announcements:** sent to loopback only. Nothing listens on or sends to the network.
- **Broker:** the gateway starts it when it is missing.

## Control from the window

- **`CAN tools` tab:** starts and stops the gateway, and plugs in or unplugs each simulated adapter or all of them.
- **Configuration:** the window opens any configuration file, takes the broker address from it, and remembers the choice. Command-line options still take precedence.
- **Gateway control:** two extra commands on the socketcand port, `< vcan-rs status >` and `< vcan-rs stop >`. That port is the one the gateway cannot run without. Web pages cannot reach them, because text outside `<...>` ends the connection.
- **Lifetime:** the gateway outlives the window, like the broker, and runs at high priority for the same reason.
- **socketcand for every interface:** the gateway starts when the window starts the broker or opens a configuration. Every physical and virtual interface is then available by name, also those added later. A gateway that the user stops stays stopped until then.
- **Copy socketcand:** a button in each row of the dashboard copies `vcan0@vcan-rs (can://127.0.0.1:29537)`. SavvyCAN builds this text from an announcement, and its connection dialog accepts it in an editable field. Its parser drops the last character, so the bracket is needed. The button is off while no gateway serves this broker.
- **`make build`:** builds in release mode and copies every program to `build/`.

## Results

Measured on 2026-12-26 with usbip-win2 0.9.8.1.

- Windows binds WinUSB to all 12 simulated adapters without an INF file.
- A WinUSB test program sent and received on `vcan0`. A frame and its echo took 0.2 to 0.4 ms (median). At 100% CPU load and normal priority it was about 90 ms, caused by waiting for the CPU.
- python-can 4.7.0 on a private broker's `vcan0`: standard, extended and empty frames passed between its gs_usb and socketcand interfaces in both directions, and between two socketcand clients. 1000 of 1000 frames arrived in order each way over gs_usb. Remote frames were not checked, because socketcand cannot carry them.
- That test found that empty frames over socketcand lacked a space. Fixed in 5df86be.
- A USB read that times out returns its whole buffer as data, which then damages later frames. The usbip-win2 0.9.8.1 source completes a cancelled request without setting its byte count to 0, which fits. The gateway cannot prevent it. python-can's gs_usb interface passed only with reads that never time out.
- CANgaroo 0.7.2 crashed once when it was closed while measuring. The crash dump shows its status panel querying an adapter that it had just closed.
- The driver's low-latency receive mode shortened only the slowest transfers in a small sample, so the default mode is used.
- The broker's device scan skips these adapters since commit 689e17d.
- The window was driven through Windows accessibility against a private broker with two virtual interfaces: start the gateway, attach both adapters, detach one, stop. Windows listed 2, 1 and 0 adapters.
- The first start of a newly copied `vcan-gateway.exe` was held up for minutes, and later starts took 0.3 s. The cause was not established. Microsoft Defender logged no block.

## TODO

- [x] N01 Save this plan
- [x] N02 GVRET and socketcand codecs
- [x] N03 Gateway server with end-to-end tests
- [x] N04 Simulated gs_usb adapters over USB/IP
- [x] N05 Attach command
- [ ] N06 Acceptance: SavvyCAN sends and receives
- [ ] N07 Acceptance: CANgaroo sends and receives
- [x] N08 User guide
- [x] N09 `make build` puts the release programs in `build/`
- [x] N10 Gateway reports its state and stops on request
- [x] N11 Start the gateway in the background, with a log file
- [x] N12 Control the gateway, the adapters and the configuration from the window
- [x] N13 Guide for the window and `make build`
- [x] N14 CAN icon for the window and the tray, coloured by the state of the broker
- [x] N15 Minimise the window to the tray, with a menu to open and exit
- [x] N16 Active channels and their frame rates when the mouse is over the tray icon
- [x] N17 Guide for the tray icon
- [ ] N18 Start the gateway together with the broker
- [ ] N19 Copy the socketcand connection of an interface
- [ ] N20 Guide for the socketcand connections
