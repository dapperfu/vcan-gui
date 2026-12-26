# Rust CAN Broker and Virtual CAN Implementation Plan

**Proposed repository:** `vcan-rs`  
**Language:** Rust  
**GUI:** egui / eframe  
**Platforms:** Windows 10/11 and Linux  
**Primary integration:** `qemu-eabivle-sil`

The objective is to provide a cross-platform CAN infrastructure that allows applications to bind to physical and virtual CAN interfaces using consistent interface names, regardless of the underlying operating system.

Your two existing `gs_usb` adapters on the same CAN network provide an excellent hardware integration test fixture.

I checked the execution environment available to me. It does not expose your workstation's USB devices or CAN interfaces, so the physical tests described below have not been executed.

---

# 1. Project objectives

The software shall provide:

- Native Windows and Linux executables.
- Physical `gs_usb` CAN adapter support.
- Virtual CAN interfaces from `vcan0` through `vcanN`.
- Multiple simultaneous application connections.
- A background CAN broker service.
- A graphical interface to discover, bind, start and stop interfaces.
- Persistent device-to-interface assignments.
- Bidirectional physical CAN loopback testing.
- QEMU CAN backend integration.
- Rust, C and Python client interfaces.
- Headless operation for CI/CD.
- Classical CAN and CAN FD support, subject to hardware capabilities.
- Deterministic simulation support for SIL.

The entire core implementation shall be open source and independent of proprietary CAN drivers.

# 2. System architecture

```mermaid
flowchart TB
    subgraph Applications
        GUI[egui Manager]
        CLI[Command Line Tools]
        QEMU[QEMU PowerPC]
        XCP[XCP Client]
        TEST[Test Automation]
    end

    GUI <--> CTRL
    CLI <--> CTRL
    QEMU <--> DATA
    XCP <--> DATA
    TEST <--> DATA

    subgraph Rust CAN Broker
        CTRL[Control API]
        DATA[Frame Transport]
        REG[Interface Registry]
        ROUTER[Frame Router]
        STAT[Statistics]
        SCHED[Simulation Scheduler]

        CTRL <--> REG
        DATA <--> ROUTER
        REG <--> ROUTER
        ROUTER --> STAT
        ROUTER <--> SCHED
    end

    ROUTER <--> PHY
    ROUTER <--> VIRT

    subgraph Physical Interfaces
        PHY[Hardware Backend]
        A[can0]
        B[can1]
        PHY <--> A
        PHY <--> B
    end

    subgraph Virtual Interfaces
        VIRT[Virtual Backend]
        V0[vcan0]
        V1[vcan1]
        VN[vcanN]
        VIRT <--> V0
        VIRT <--> V1
        VIRT <--> VN
    end
```

The broker owns the hardware connections. Applications subscribe to logical interfaces through the broker.

Closing the GUI shall leave the broker running unless the user explicitly stops it.

# 3. Repository structure

```text
vcan-rs/
├── Cargo.toml
├── Cargo.lock
├── README.md
├── AGENTS.md
├── LICENSE
├── rust-toolchain.toml
│
├── crates/
│   ├── vcan-core/
│   ├── vcan-protocol/
│   ├── vcan-broker/
│   ├── vcan-client/
│   ├── vcan-discovery/
│   ├── vcan-virtual/
│   ├── vcan-socketcan/
│   ├── vcan-gs-usb/
│   ├── vcan-scheduler/
│   ├── vcan-diagnostics/
│   ├── vcan-ffi/
│   └── vcan-python/
│
├── applications/
│   ├── vcand/
│   ├── vcan-gui/
│   ├── vcanctl/
│   ├── vcandump/
│   ├── vcansend/
│   ├── vcangen/
│   └── vcantest/
│
├── integrations/
│   ├── qemu/
│   ├── python-can/
│   └── matlab/
│
├── config/
│   ├── default.toml
│   ├── dual-gs-usb.toml
│   └── sil.toml
│
├── tests/
│   ├── unit/
│   ├── integration/
│   ├── hardware/
│   ├── performance/
│   └── regression/
│
├── packaging/
│   ├── debian/
│   ├── systemd/
│   └── windows/
│
└── docs/
    ├── requirements/
    ├── architecture/
    ├── protocol/
    ├── testing/
    └── user-guide/
```

## 3.1 Rust dependencies

| Component | Proposed crate | Purpose |
|---|---|---|
| GUI | `egui` | Immediate-mode GUI |
| Application framework | `eframe` | Native desktop application |
| Asynchronous execution | `tokio` | Broker and device tasks |
| USB access | `nusb` | Cross-platform USB communication |
| GS-USB | `gsusbio` | Candidate hardware implementation |
| Linux CAN | `socketcan` | Native SocketCAN |
| Serialization | `serde` | Configuration and protocol |
| Configuration | `toml` | Persistent settings |
| CLI | `clap` | Command-line parsing |
| Logging | `tracing` | Structured diagnostics |
| Errors | `thiserror` | Typed errors |
| Frame queues | `tokio::sync` | Bounded asynchronous queues |
| Python | `pyo3` | Python bindings |
| C API | `cbindgen` | Generate C headers |
| Testing | `proptest` | Property-based tests |
| Benchmarking | `criterion` | Performance measurements |

There is already a promising Rust implementation called [`gsusbio`](https://docs.rs/gsusbio/latest/gsusbio/), built on `nusb`, which supports Classical CAN and CAN FD. I would evaluate it before implementing the USB protocol independently. Its documentation specifically distinguishes USB write completion from CAN acknowledgement, which matters for hardware testing. [Rust](https://docs.rs/gsusbio/latest/gsusbio/?utm_source=chatgpt.com)

# 4. GUI design

The GUI shall be a native desktop application with a professional engineering-tool appearance, supporting light and dark themes.

## 4.1 Main interface

**Window title:** `Virtual CAN Manager`

### Service controls

| Broker status | Connected clients | Active interfaces | Actions |
|---|---:|---:|---|
| 🟢 Running | 4 | 12 | Start / Stop / Restart |

### Physical interfaces

| Interface | Device | Serial | Bitrate | State | RX | TX | Errors | Actions |
|---|---|---|---:|---|---:|---:|---:|---|
| can0 | GS-USB #1 | Device A | 500k | 🟢 UP | 12,482 | 10,030 | 0 | Stop · Unbind |
| can1 | GS-USB #2 | Device B | 500k | 🟢 UP | 10,030 | 12,482 | 0 | Stop · Unbind |

*Illustrative values. Actual serial numbers and capabilities will be discovered at runtime.*

### Virtual interfaces

| Interface | State | Clients | RX | TX | Actions |
|---|---|---:|---:|---:|---|
| vcan0 | 🟢 UP | 3 | 104,522 | 104,522 | Stop · Delete |
| vcan1 | 🟢 UP | 2 | 12,400 | 12,400 | Stop · Delete |
| vcan2 | ⚪ DOWN | 0 | 0 | 0 | Start · Delete |
| vcan3 | ⚪ DOWN | 0 | 0 | 0 | Start · Delete |

### Main toolbar

- Scan USB Devices
- Bind Device
- Add Virtual Interface
- Start All
- Stop All
- Run Loopback Test
- Import Configuration
- Export Configuration

## 4.2 Navigation

| Tab | Function |
|---|---|
| Dashboard | Interface management and status |
| USB Devices | Hardware enumeration and binding |
| Virtual CAN | Create and remove virtual buses |
| CAN Monitor | Live CAN traffic |
| Transmit | Manual and periodic messages |
| Loopback | Automated hardware testing |
| Routing | Optional interface forwarding |
| Statistics | Throughput, utilization and errors |
| Clients | Connected applications |
| Settings | Broker and persistent configuration |
| Logs | Runtime diagnostics |

## 4.3 Device binding dialog

The user shall be able to configure the following fields.

| Setting | Default |
|---|---|
| Interface name | `can0` |
| Device | Discovered USB adapter |
| Channel | 0 |
| Nominal bitrate | 500000 |
| CAN FD | Disabled |
| Data bitrate | 2000000 |
| Listen only | Disabled |
| Controller loopback | Disabled |
| Automatic restart | 100 ms, where supported |
| Auto-start | Enabled after explicit selection |
| Persistent binding | Enabled |
| Termination | Hardware dependent |

Device binding and interface activation shall be separate operations.

Binding associates a physical adapter with a logical name. Starting opens and configures the CAN controller.

## 4.4 Interface state machine

```mermaid
stateDiagram-v2
    [*] --> Discovered
    Discovered --> Bound : Bind
    Bound --> Starting : Start
    Starting --> Active : Success
    Starting --> Fault : Failure
    Active --> Stopping : Stop
    Stopping --> Bound : Closed
    Active --> BusOff : CAN fault
    BusOff --> Active : Recovery
    Active --> Disconnected : USB removed
    Disconnected --> Bound : USB restored
    Fault --> Bound : Reset
    Bound --> Discovered : Unbind
```

Binding shall persist across application restarts and operating system reboots.

# 5. Physical GS-USB implementation

## 5.1 Platform strategy

| Operating system | Preferred backend |
|---|---|
| Linux | Existing kernel `gs_usb` driver through SocketCAN |
| Windows | Direct USB communication through WinUSB and `nusb` |
| Linux development testing | Optional direct USB backend |
| Virtual-only operation | Pure Rust |

On Linux, the application shall avoid detaching the existing kernel driver during normal operation.

On Windows, the application shall detect whether a compatible USB driver is installed and report any required driver setup.

## 5.2 Persistent device identification

The two connected adapters may have identical vendor and product IDs. Enumeration order is insufficient for persistent binding.

The software shall identify devices using the following priority.

1. Unique USB serial number.
2. User-assigned persistent hardware identifier.
3. USB topology or physical port path.
4. Explicit user selection when identification remains ambiguous.

The software shall never silently exchange `can0` and `can1` when devices are unplugged or reconnected.

## 5.3 Hardware abstraction

```rust
pub trait CanBackend: Send {
    fn capabilities(&self) -> CanCapabilities;

    fn configure(
        &mut self,
        config: &CanConfig,
    ) -> Result<(), CanError>;

    fn start(&mut self) -> Result<(), CanError>;

    fn stop(&mut self) -> Result<(), CanError>;

    fn transmit(
        &mut self,
        frame: &CanFrame,
    ) -> Result<(), CanError>;

    fn statistics(&self) -> CanStatistics;
}
```

Receive handling shall operate through asynchronous event streams or dedicated device workers.

The GUI shall never perform blocking USB operations on its rendering thread.

## 5.4 Common CAN frame representation

```rust
pub struct CanFrame {
    pub timestamp_ns: u64,
    pub identifier: u32,
    pub flags: FrameFlags,
    pub length: u8,
    pub data: [u8; 64],
}
```

The common representation shall support:

- Standard 11-bit identifiers.
- Extended 29-bit identifiers.
- Remote transmission requests.
- Classical CAN.
- CAN FD.
- Bit rate switching.
- Error state indicators.
- Hardware timestamps where available.
- Explicit clock-domain identification in transport metadata.

# 6. Physical loopback testing

This should be one of the first implementation milestones.

Your two physical adapters on the same CAN network allow testing the entire transmit and receive path.

```mermaid
flowchart TB
    T[Automated Test Runner]

    T --> A[can0 GS-USB]
    A --> B[CAN Transceiver A]
    B --> BUS[Physical CAN Bus]
    BUS --> C[CAN Transceiver B]
    C --> D[can1 GS-USB]
    D --> T

    D -. Reverse test .-> BUS
    BUS -. Reverse test .-> A
```

## 6.1 Test configuration

| Parameter | Initial value |
|---|---|
| Adapter A | `can0` |
| Adapter B | `can1` |
| CAN bitrate | 500 kbit/s |
| Frame format | Classical CAN |
| Transmit ID A | `0x701` |
| Transmit ID B | `0x702` |
| Payload length | 8 bytes |
| Frame count | 10,000 each direction |
| Initial transmission period | 10 ms |
| Receive timeout | 100 ms |
| Controller loopback | Disabled |
| Software forwarding | Disabled |
| Listen-only mode | Disabled |

The test IDs shall be configurable and verified as available on an isolated bench network before transmission.

**The broker shall never automatically bridge `can0` and `can1` when they are connected to the same physical bus.** Doing so could create repeated frame forwarding.

## 6.2 Loopback test modes

| Test | Direction | Purpose |
|---|---|---|
| LB-001 | can0 → can1 | Verify adapter A transmission |
| LB-002 | can1 → can0 | Verify adapter B transmission |
| LB-003 | Bidirectional | Simultaneous traffic |
| LB-004 | Ping-pong | Round-trip latency |
| LB-005 | Incrementing payload | Data integrity |
| LB-006 | Random payload | Corruption detection |
| LB-007 | Extended IDs | 29-bit identifier support |
| LB-008 | DLC 0 through 8 | Frame length validation |
| LB-009 | Increasing load | Throughput limits |
| LB-010 | Sustained traffic | Long-duration reliability |
| LB-011 | USB disconnect | Device recovery |
| LB-012 | Broker restart | Persistent binding |
| LB-013 | Multiple subscribers | Frame distribution |
| LB-014 | CAN FD | Capability-dependent testing |
| LB-015 | Reversed USB enumeration | Persistent device identity |

## 6.3 Test payload

Each transmitted frame shall contain identifying information sufficient to detect loss, corruption, duplicates and stale frames.

| Byte | Contents |
|---:|---|
| 0 | Source identifier |
| 1 | Test run identifier |
| 2–5 | 32-bit sequence counter |
| 6–7 | CRC-16 |

A received frame shall only count as a successful physical transmission when received through the opposite physical adapter.

SocketCAN normally provides local software loopback to other sockets on the same interface, which must be excluded from physical test results. [The Linux Kernel documentation](https://docs.kernel.org/next/networking/can.html?utm_source=chatgpt.com)

## 6.4 GUI loopback test panel

The following is an illustrative successful test report.

| Measurement | can0 → can1 | can1 → can0 |
|---|---:|---:|
| Frames requested | 10,000 | 10,000 |
| Frames received | 10,000 | 10,000 |
| Missing frames | 0 | 0 |
| Duplicate frames | 0 | 0 |
| Corrupted payloads | 0 | 0 |
| Out-of-order frames | 0 | 0 |
| Controller errors | 0 | 0 |
| Receive overruns | 0 | 0 |
| Result | PASS | PASS |

The GUI shall additionally display:

- Minimum, average and maximum latency.
- P50, P95, P99 and P99.9 latency.
- Round-trip latency histogram.
- Frames per second.
- Estimated bus utilization.
- Error counters.
- Test progress.
- Elapsed and remaining time.

Latency measurements shall distinguish host-observed timing from hardware timestamps.

Test results shall be exportable as CSV, JSON and JUnit XML.

## 6.5 Proposed CLI hardware test

```bash
vcantest loopback \
    --interface-a can0 \
    --interface-b can1 \
    --bitrate 500000 \
    --count 10000 \
    --period-us 10000 \
    --bidirectional \
    --verify-payload \
    --report results.json
```

Long-duration regression testing:

```bash
vcantest loopback \
    --interface-a can0 \
    --interface-b can1 \
    --duration 8h \
    --period-us 10000 \
    --bidirectional \
    --report endurance.json
```

The CLI shall return a nonzero exit code on test failure.

# 7. Virtual CAN implementation

Each virtual CAN interface shall provide an independent logical broadcast domain.

```mermaid
flowchart TB
    A[QEMU Instance 1]
    B[QEMU Instance 2]
    C[XCP Calibration Client]
    D[CAN Traffic Monitor]
    E[Python Test Runner]

    A <--> V0[vcan0]
    B <--> V0
    C <--> V0
    D <--> V0

    A <--> V1[vcan1]
    E <--> V1
    D <--> V1
```

## 7.1 Required behavior

- Dynamically create and destroy interfaces.
- Permit multiple readers and writers.
- Support configurable receive filters.
- Support optional reception of transmitted frames.
- Maintain independent statistics.
- Provide bounded subscriber queues.
- Report dropped frames.
- Prevent slow clients from blocking unrelated clients.
- Support independent interface start and stop.
- Preserve interface isolation.

## 7.2 Simulation modes

| Mode | Description |
|---|---|
| Immediate | Deliver frames as quickly as possible |
| Real-time | Schedule frames against the host clock |
| CAN timing | Model bitrate, arbitration and transmission duration |
| Lockstep | Synchronize delivery with QEMU virtual time |

Immediate mode shall be implemented first.

Lockstep mode shall eventually integrate with your existing `icount` SIL synchronization mechanism.

# 8. Broker communication protocol

I would separate configuration traffic from CAN frame traffic.

| Transport | Function | Proposed implementation |
|---|---|---|
| Control | Discovery, binding, status | JSONL |
| Data | CAN frame transmission | Binary framed protocol |
| Events | Device state and errors | JSONL |
| Local Linux IPC | Client connections | Unix domain sockets |
| Local Windows IPC | Client connections | Named pipes |
| Portable IPC | QEMU integration | Loopback TCP |

The default TCP listener shall bind to localhost only.

## 8.1 Example control messages

Bind a device:

```json
{
  "version": 1,
  "command": "bind",
  "interface": "can0",
  "backend": "gs_usb",
  "serial": "DEVICE_A",
  "channel": 0
}
```

Start an interface:

```json
{
  "version": 1,
  "command": "start",
  "interface": "can0",
  "bitrate": 500000
}
```

Create ten virtual interfaces:

```json
{
  "version": 1,
  "command": "create_virtual_range",
  "prefix": "vcan",
  "first": 0,
  "last": 9
}
```

## 8.2 Proposed binary frame header

| Offset | Size | Field |
|---:|---:|---|
| 0 | 2 | Magic |
| 2 | 1 | Protocol version |
| 3 | 1 | Message type |
| 4 | 4 | Interface ID |
| 8 | 8 | Timestamp |
| 16 | 4 | CAN identifier |
| 20 | 2 | Flags |
| 22 | 1 | Payload length |
| 23 | 1 | Clock domain |
| 24 | 4 | Sequence number |
| 28 | 0–64 | Payload |

All fields shall have explicitly defined byte order.

The implementation shall serialize fields individually to avoid compiler-dependent structure padding.

# 9. Configuration persistence

```toml
[broker]
name = "vcan-rs"
autostart = true
listen = "127.0.0.1:29536"
queue_capacity = 8192

[gui]
theme = "system"
refresh_hz = 20
minimize_to_tray = true

[[physical]]
name = "can0"
backend = "gs_usb"
serial = "DEVICE_A"
channel = 0
bitrate = 500000
fd = false
autostart = true

[[physical]]
name = "can1"
backend = "gs_usb"
serial = "DEVICE_B"
channel = 0
bitrate = 500000
fd = false
autostart = true

[virtual]
prefix = "vcan"
count = 10
autostart = true
mode = "immediate"

[loopback]
interface_a = "can0"
interface_b = "can1"
count = 10000
period_us = 10000
timeout_ms = 100
```

The device serial numbers are placeholders pending discovery.

# 10. QEMU SIL integration

QEMU already provides a CAN bus abstraction and a SocketCAN host backend. The proposed implementation would add a portable broker backend alongside it. [www.qemu.org](https://www.qemu.org/docs/master/system/devices/can.html?utm_source=chatgpt.com)

The broker and its client library shall be implemented in Rust. A small QEMU-compatible C adapter can handle QEMU object registration and CAN bus callbacks.

## 10.1 Proposed QEMU invocation

```bash
qemu-system-ppc \
    -M mpc5744p \
    -kernel firmware.elf \
    -object can-bus,id=canbus0 \
    -object can-host-broker,id=host0,canbus=canbus0,channel=vcan0 \
    -object can-bus,id=canbus1 \
    -object can-host-broker,id=host1,canbus=canbus1,channel=can0
```

These are proposed extensions and require implementation in your QEMU fork.

## 10.2 End-to-end SIL hardware test

```mermaid
flowchart TB
    FW[PowerPC Firmware]
    FC[Emulated FlexCAN]
    QB[QEMU CAN Bus]
    BR[Rust CAN Broker]
    A[can0 GS-USB]
    BUS[Physical CAN Network]
    B[can1 GS-USB]
    TEST[Rust SIL Test Runner]

    FW <--> FC
    FC <--> QB
    QB <--> BR
    BR <--> A
    A <--> BUS
    BUS <--> B
    B <--> TEST
```

This will allow your unmodified PowerPC firmware to transmit through an actual physical CAN network and receive responses from the test runner.

It also provides an integration path for your XCP client, FreeRTOS applications and Embedded Coder target.

# 11. Implementation milestones

| Milestone | Deliverable | Acceptance criterion |
|---|---|---|
| M01 | Cargo workspace | Builds on Windows and Linux |
| M02 | CAN core types | Identifier, payload and flag tests pass |
| M03 | USB discovery | Both adapters individually identified |
| M04 | Physical backend | Each adapter starts and stops independently |
| M05 | Hardware loopback | 10,000 verified frames each direction |
| M06 | Persistent bindings | Device names survive reconnection |
| M07 | Broker service | Multiple independent clients connect |
| M08 | Virtual CAN | `vcan0` through `vcan9` operate independently |
| M09 | egui manager | Discover, bind, start, stop and unbind |
| M10 | GUI loopback panel | Execute and export physical tests |
| M11 | CLI utilities | Send, receive, generate and monitor |
| M12 | QEMU integration | Firmware communicates over virtual CAN |
| M13 | Physical SIL integration | Firmware communicates through both adapters |
| M14 | Python and C APIs | External application integration passes |
| M15 | Deterministic scheduling | Repeatable lockstep test results |
| M16 | Packaging | Windows installer and Linux `.deb` |
| M17 | Endurance testing | Eight-hour hardware regression passes |

# 12. Estimated engineering effort

These are planning estimates for one experienced Rust developer, assuming the existing USB crate proves suitable.

| Component | Estimated hours |
|---|---:|
| Workspace and core types | 8–12 |
| USB discovery and identification | 12–20 |
| GS-USB hardware backend | 24–48 |
| Physical loopback testing | 12–20 |
| Virtual CAN implementation | 16–24 |
| Broker and IPC | 24–40 |
| GUI implementation | 32–56 |
| CLI utilities | 12–20 |
| QEMU integration | 24–48 |
| Python and C bindings | 16–24 |
| Deterministic scheduling | 40–80 |
| Packaging and regression | 24–40 |
| **Total** | **244–432 hours** |

The estimate excludes implementing a complete missing FlexCAN peripheral model in QEMU and developing a Windows kernel driver.

# 13. Recommended first release

I would scope **v0.1.0** around proving the physical hardware and GUI before expanding the simulation capabilities.

- [ ] Rust Cargo workspace.
- [ ] Native egui application.
- [ ] Discover both connected `gs_usb` adapters.
- [ ] Display USB identifiers and device capabilities.
- [ ] Bind adapters to `can0` and `can1`.
- [ ] Start and stop independently at 500 kbit/s.
- [ ] Save and restore bindings.
- [ ] Display live receive and transmit counters.
- [ ] Execute bidirectional physical loopback tests.
- [ ] Verify payload integrity and sequence numbers.
- [ ] Export test results.
- [ ] Create `vcan0` through `vcan9`.
- [ ] Support multiple client connections.
- [ ] Build Windows `.exe` and Linux `.deb` packages.

**The first hardware acceptance milestone should be two independently identified GS-USB adapters exchanging 10,000 verified frames in each direction with zero missing, duplicated or corrupted frames.** That establishes a working foundation for the broker, GUI and subsequent QEMU SIL integration.