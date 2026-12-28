# Vector virtual channel link for CANape

`vcan-gateway` links a broker interface to one of Vector's virtual CAN channels. CANape opens that channel as usual and reaches the device behind `can0` or `vcan0`.

```
CANape <-> Vector virtual channel <-> vcan-gateway <-> vcand <-> can0 (CANable) or vcan0
```

**Status:** in progress. On 2026-12-27 the user confirmed question 1 and changed none of the other proposed answers.

## Questions

The proposed answer applies unless the user changes it.

| # | Question | Proposed answer |
|---:|---|---|
| 1 | Does the CANape licence allow measuring on a virtual channel without Vector hardware? | Yes. The user reports that CANape goes online on it |
| 2 | Which interfaces can be linked? | Any, physical or virtual. The user names the interface and the channel |
| 3 | May CANape transmit on a real bus through the link? | Yes, with the same rules as any broker client. XCP and CCP need it |
| 4 | Are links restored after a restart? | No. They are made again, like simulated gs_usb adapters. Saving them would change the configuration file, which older versions then reject |
| 5 | Two interfaces on one channel, or one interface on two channels | Refused. The first would join two CAN buses |
| 6 | The interface is stopped or unplugged | The link stays and carries frames again when the interface runs. It never starts an interface |
| 7 | CANape sends a frame that the adapter cannot send | Logged and counted. CANape has already seen it as sent and cannot be told |
| 8 | CAN FD | Included if V02 shows that it works without taking control of the channel. Otherwise Classical CAN first, and FD frames are skipped and counted |
| 9 | Who sets the bitrate of the virtual channel? | CANape. The link never asks for that right. The real bus keeps the broker's bitrate |
| 10 | Where does Vector's library come from? | The installed copy: the path given with `--vector-library`, then the Windows system folder, then CANape's folder. It is not shipped with vcan-rs |
| 11 | PC without Vector software | Everything else works. Only `link` fails, and says what is missing |
| 12 | More than two channels | Not provided. The number belongs to Vector's driver, which reports two on this PC |
| 13 | Control from the window | Yes, after the command line works: link and unlink on the **CAN tools** tab |
| 14 | Automated tests on a Vector channel | Only on request, because frames reach every program on that channel, also a measuring CANape |
| 15 | Which device proves that it works? | An XCP or CCP device of the user on a CANable. Without one, sending and tracing frames in CANape |

## Findings

Checked on this PC on 2026-12-27.

- CANape 25.0.0.668 is installed and brings `vxlapi64.dll` in its `Exec64` folder. The Windows system folders have no copy.
- That library reports two channels, `Virtual Channel 1` and `Virtual Channel 2`, and no Vector hardware. Both carry a capability flag that is taken to mean ISO CAN FD, from memory of the header.
- Two processes opened `Virtual Channel 1` at the same time without the right to configure it. 200 of 200 round trips of Classical frames succeeded, median 0.009 ms, slowest 29.7 ms.
- CANape was running during that test. Whether it used the channel is not known.
- Not tested: CANape on a virtual channel, CAN FD, extended and remote frames, high load, and Vector hardware.

## Design

- **`crates/vcan-vector`:** loads the library while running, lists channels, and opens one for sending and receiving. It converts between Vector's events and `CanFrame`.
- **Unsafe code:** the workspace forbids it, and calls into the library need it. This crate has its own lint settings. All other crates keep the ban.
- **Link:** a new module in `vcan-gateway`. Each link is one broker client, through the existing `session::join`, so transmit locks, queues and drop counts apply unchanged.
- **No echo:** the broker does not return the link's own frames (`receive_own` is off), and the link ignores the library's confirmations of its own frames. A frame therefore crosses the link once.
- **Sent frames of other clients:** CANape also sees what other broker clients send on the interface, as other tools do.
- **Commands:** `vcan-gateway channels` lists Vector channels. `link can0 1` and `unlink can0` change a running gateway.
- **Gateway control:** new commands on the socketcand port, `< vcan-rs link can0 1 >`, `< vcan-rs unlink can0 >` and `< vcan-rs links >`. The existing status answer stays as it is, because its last part is a list of names of any length.
- **Lost broker:** the link reports it, retries, and resumes. The CANape side stays open.
- **Overflow:** frames lost in Vector's receive queue or the broker's queue are counted and logged.

## What CANape cannot see

- Bus-off, error frames and missing acknowledgements of the real bus.
- The real bitrate. A wrong bitrate in CANape has no effect on the real bus.
- The adapter's own timestamps. The virtual channel stamps a frame when the link delivers it, so delays in the broker and the gateway are included.

## Not included

- Vector hardware as a broker adapter. It can reuse `vcan-vector`, but needs a Vector device for testing and has its own plan.
- Imitating a Vector USB device.

## Verification

- **Unit tests:** conversion of standard, extended, remote and, if included, FD frames in both directions, and refusal of double links.
- **On request, on a real virtual channel:** a private broker and `vcan0`, frames in both directions, order, no echo, and 10,000 frames without unreported loss. CANape must be closed or not use that channel, and the user is asked first.
- **CANape:** the user's device goes online over a linked `can0`, and a measurement runs for 10 minutes without lost frames.
- **Without Vector software:** `link` fails with a clear message, and the other servers still work.

## TODO

- [x] V01 Save this plan
- [ ] V02 Test CANape on `Virtual Channel 1` with the user, and CAN FD without the right to configure the channel
- [ ] V03 `vcan-vector`: load the library, list channels, convert and exchange frames
- [ ] V04 Link module in the gateway, with tests
- [ ] V05 `channels`, `link` and `unlink` commands
- [ ] V06 Tests on a virtual channel, on request
- [ ] V07 Acceptance: CANape reaches a device through `can0`
- [ ] V08 Link and unlink from the window
- [ ] V09 User guide, including the exception to "No bridging"
