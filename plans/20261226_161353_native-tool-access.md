# Native access for CANgaroo and SavvyCAN

Existing CAN tools reach broker interfaces through protocols they already support, without changes to the tools.

## Decisions

| # | Question | Answer |
|---:|---|---|
| 1 | CANgaroo on Windows | A DLL with the PCAN-Basic API replaces the `PCANBasic.dll` in its folder |
| 2 | SavvyCAN | GVRET over TCP, and socketcand |
| 3 | Workspace | Same folder as the v0.1.0 Build. New crates only |
| 4 | Test tools | CANgaroo 0.7.2 and SavvyCAN V243_2, unpacked outside the project |
| 5 | Transmitting on physical interfaces | Allowed, with the same rules as any broker client |
| 6 | Tool asks for another bitrate | The broker's bitrate stays and the mismatch is logged |
| 7 | Tool opens a stopped interface | It is shown as bus-off and is not started |
| 8 | Interfaces offered | All of them, physical first |
| 9 | Network server | Separate program |
| 10 | Real PEAK adapters | Keep working: the DLL passes them to the original DLL |
| 11 | DLL installation | A command that backs up the original and can restore it |
| 12 | CAN FD | Where the tool supports it. Otherwise FD frames are skipped and counted |

## Findings

Read in the tools' sources on 2026-12-26.

- CANgaroo has a network driver, CANblaster, whose send function does nothing. Its SLCAN driver lists only ports with known USB ids. Its Windows release is built with the PEAK driver.
- The CANgaroo PEAK driver uses Classical CAN calls only, and reads one frame for each receive event.
- SavvyCAN connects to GVRET on port 23, which it does not let the user change, and masks the bus to 2 bits when it sends.
- SavvyCAN accepts a socketcand greeting only when `< hi >` arrives alone. It treats identifiers up to 0x7FF as standard.
- SavvyCAN lists servers that announce themselves on UDP 17222 (GVRET) and 42000 (socketcand).

## Design

- **`applications/vcan-gateway`:** serves GVRET and socketcand, and installs the DLL. Each tool connection is one broker client, so broker rules apply unchanged.
- **`crates/vcan-pcanbasic`:** builds `PCANBasic.dll`. It is the only crate that allows `unsafe`, because its API is C.
- **Order:** physical interfaces, then virtual ones, each in natural order (`vcan2` before `vcan10`).
- **GVRET:** group N of 4 interfaces is served at `127.0.0.N`, port 23.
- **socketcand:** `127.0.0.1:29537`. Raw mode only.
- **Announcements:** sent to loopback only. Nothing listens on or sends to the network.
- **PCAN channels:** interfaces take `PCAN_LANBUS1` to `PCAN_LANBUS16`, skipping channels a real PCAN gateway uses. More than 16 interfaces do not fit and the rest are logged.
- **Broker:** the gateway starts it when it is missing. The DLL does not, because it runs inside another program.

## TODO

- [x] N01 Save this plan
- [ ] N02 GVRET and socketcand codecs
- [ ] N03 Gateway server with end-to-end tests
- [ ] N04 PCAN-Basic DLL with pass-through to the original
- [ ] N05 DLL install and remove commands
- [ ] N06 Acceptance: SavvyCAN sends and receives
- [ ] N07 Acceptance: CANgaroo sends and receives
- [ ] N08 User guide
