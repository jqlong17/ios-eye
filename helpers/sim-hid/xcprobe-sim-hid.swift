#!/usr/bin/env swift
// xcprobe-sim-hid: Zero-XCUITest iOS Simulator touch/swipe/scroll injector
// Uses Xcode 27 / iOS 26+ DTUHID (`com.apple.coredevice.feature.remote.hid.digitizer`) over plain XPC.
// Compiles standalone with `swiftc -O xcprobe-sim-hid.swift -o xcprobe-sim-hid` (zero external deps).

import Darwin
import Foundation
import XPC

private let kServiceName = "com.apple.coredevice.feature.remote.hid.digitizer"

private typealias EndpointFromPort = @convention(c) (mach_port_t, UInt64, UInt64) -> Unmanaged<AnyObject>?
private typealias ConnectionFromEndpoint = @convention(c) (xpc_object_t) -> Unmanaged<AnyObject>?
private typealias EnableSim2Host = @convention(c) (xpc_connection_t) -> Void

@objc private protocol SimServiceContextProto {
    @objc(sharedServiceContextForDeveloperDir:error:)
    static func sharedServiceContext(forDeveloperDir dir: String?, error: AutoreleasingUnsafeMutablePointer<NSError?>?) -> AnyObject?
    @objc(defaultDeviceSetWithError:)
    func defaultDeviceSet(error: AutoreleasingUnsafeMutablePointer<NSError?>?) -> AnyObject?
}

@objc private protocol SimDeviceSetProto {
    @objc var devices: [AnyObject] { get }
}

@objc private protocol SimDeviceProto {
    @objc var UDID: UUID { get }
    @objc var name: String { get }
    @objc var state: UInt64 { get } // 3 == Booted
    @objc(lookup:error:)
    func lookup(_ serviceName: String, error: AutoreleasingUnsafeMutablePointer<NSError?>?) -> mach_port_t
}

func fail(_ msg: String) -> Never {
    FileHandle.standardError.write(Data("xcprobe-sim-hid error: \(msg)\n".utf8))
    exit(1)
}

func loadCoreSimulator() {
    let candidates = [
        "/Library/Developer/PrivateFrameworks/CoreSimulator.framework/CoreSimulator",
        "/Applications/Xcode.app/Contents/Developer/Library/PrivateFrameworks/CoreSimulator.framework/CoreSimulator",
    ]
    for path in candidates {
        if dlopen(path, RTLD_NOW) != nil {
            return
        }
    }
    fail("failed to dlopen CoreSimulator.framework")
}

func findSimDevice(target: String) -> AnyObject {
    loadCoreSimulator()
    guard let ctxClass: AnyClass = objc_getClass("SimServiceContext") as? AnyClass else {
        fail("SimServiceContext class not found")
    }
    var err: NSError?
    let ctxType = unsafeBitCast(ctxClass, to: SimServiceContextProto.Type.self)
    guard let ctx = ctxType.sharedServiceContext(forDeveloperDir: nil, error: &err) else {
        fail("sharedServiceContext failed: \(err?.localizedDescription ?? "unknown")")
    }
    let ctxObj = unsafeBitCast(ctx, to: SimServiceContextProto.self)
    guard let deviceSet = ctxObj.defaultDeviceSet(error: &err) else {
        fail("defaultDeviceSet failed: \(err?.localizedDescription ?? "unknown")")
    }
    let setObj = unsafeBitCast(deviceSet, to: SimDeviceSetProto.self)
    let devices = setObj.devices

    if target == "booted" {
        if let booted = devices.first(where: { unsafeBitCast($0, to: SimDeviceProto.self).state == 3 }) {
            return booted
        }
        fail("no booted iOS Simulator found")
    }
    if let matched = devices.first(where: {
        let d = unsafeBitCast($0, to: SimDeviceProto.self)
        return d.UDID.uuidString.caseInsensitiveCompare(target) == .orderedSame || d.name == target
    }) {
        return matched
    }
    fail("simulator '\(target)' not found")
}

func connectDTUHID(device: AnyObject) -> xpc_connection_t {
    guard let handle = dlopen(nil, RTLD_NOW) else {
        fail("dlopen(nil) failed")
    }
    defer { dlclose(handle) }
    guard
        let pEndpoint = dlsym(handle, "xpc_endpoint_create_mach_port_4sim"),
        let pConn = dlsym(handle, "xpc_connection_create_from_endpoint"),
        let pEnable = dlsym(handle, "xpc_connection_enable_sim2host_4sim")
    else {
        fail("DTUHID private XPC symbols unavailable (requires macOS / Xcode 26+)")
    }
    let endpointFromPort = unsafeBitCast(pEndpoint, to: EndpointFromPort.self)
    let connectionFromEndpoint = unsafeBitCast(pConn, to: ConnectionFromEndpoint.self)
    let enableSim2Host = unsafeBitCast(pEnable, to: EnableSim2Host.self)

    let dev = unsafeBitCast(device, to: SimDeviceProto.self)
    var err: NSError?
    let port = dev.lookup(kServiceName, error: &err)
    if port == MACH_PORT_NULL {
        fail("SimDevice.lookup(\(kServiceName)) failed: \(err?.localizedDescription ?? "null port")")
    }
    guard
        let endpoint = endpointFromPort(port, 0, 0)?.takeRetainedValue() as? xpc_object_t,
        let conn = connectionFromEndpoint(endpoint)?.takeRetainedValue() as? xpc_connection_t
    else {
        fail("failed to create XPC connection from DTUHID endpoint")
    }
    enableSim2Host(conn)
    xpc_connection_set_event_handler(conn) { _ in }
    xpc_connection_resume(conn)
    confirmLiveness(conn: conn)
    return conn
}

func confirmLiveness(conn: xpc_connection_t) {
    let payload = xpc_dictionary_create(nil, nil, 0)
    xpc_dictionary_set_uint64(payload, "usageCode", 0)
    xpc_dictionary_set_uint64(payload, "state", 2) // up

    let env = xpc_dictionary_create(nil, nil, 0)
    xpc_dictionary_set_string(env, "messageType", "IndigoKeyboardButtonEvent")
    xpc_dictionary_set_bool(env, "isBarrier", true)
    xpc_dictionary_set_string(env, "featureIdentifier", kServiceName)
    xpc_dictionary_set_value(env, "payload", payload)

    let reply = xpc_connection_send_message_with_reply_sync(conn, env)
    if xpc_get_type(reply) == XPC_TYPE_ERROR {
        fail("dtuhidd did not respond to liveness barrier")
    }
    // Wait for dtuhidd virtual digitizer open tail (mirrors idb DTUHIDTiming.replyTail)
    usleep(200_000)
}

func sendDigitizerEvent(conn: xpc_connection_t, nx: Double, ny: Double, eventType: UInt64, isBarrier: Bool = false) {
    let pt = xpc_dictionary_create(nil, nil, 0)
    xpc_dictionary_set_double(pt, "x", min(max(nx, 0.0), 1.0))
    xpc_dictionary_set_double(pt, "y", min(max(ny, 0.0), 1.0))

    let payload = xpc_dictionary_create(nil, nil, 0)
    xpc_dictionary_set_value(payload, "pointOne", pt)
    xpc_dictionary_set_uint64(payload, "eventType", eventType)
    xpc_dictionary_set_uint64(payload, "edge", 0)
    xpc_dictionary_set_uint64(payload, "target", 0)

    let env = xpc_dictionary_create(nil, nil, 0)
    xpc_dictionary_set_string(env, "messageType", "IndigoDigitizerEvent")
    xpc_dictionary_set_bool(env, "isBarrier", isBarrier)
    xpc_dictionary_set_string(env, "featureIdentifier", kServiceName)
    xpc_dictionary_set_value(env, "payload", payload)

    xpc_connection_send_message(conn, env)
}

func sendKeyEvent(conn: xpc_connection_t, usageCode: UInt64, down: Bool) {
    let payload = xpc_dictionary_create(nil, nil, 0)
    xpc_dictionary_set_uint64(payload, "usageCode", usageCode)
    xpc_dictionary_set_uint64(payload, "state", down ? 1 : 2) // 1=down, 2=up

    let env = xpc_dictionary_create(nil, nil, 0)
    xpc_dictionary_set_string(env, "messageType", "IndigoKeyboardButtonEvent")
    xpc_dictionary_set_bool(env, "isBarrier", false)
    xpc_dictionary_set_string(env, "featureIdentifier", kServiceName)
    xpc_dictionary_set_value(env, "payload", payload)

    xpc_connection_send_message(conn, env)
}

func usageCodeForKey(_ name: String) -> UInt64? {
    switch name.lowercased() {
    case "return", "enter": return 40
    case "escape", "esc": return 41
    case "backspace", "delete": return 42
    case "tab": return 43
    case "space": return 44
    case "right": return 79
    case "left": return 80
    case "down": return 81
    case "up": return 82
    case "a": return 4
    case "c": return 6
    case "v": return 25
    case "x": return 27
    case "z": return 29
    default: return UInt64(name)
    }
}

func drain(conn: xpc_connection_t) {
    let sem = DispatchSemaphore(value: 0)
    xpc_connection_send_barrier(conn) {
        sem.signal()
    }
    _ = sem.wait(timeout: .now() + .seconds(2))
    usleep(80_000)
}

// MARK: - CLI Entry
// Usage:
//   xcprobe-sim-hid tap   <target> <nx> <ny> [hold_ms]
//   xcprobe-sim-hid swipe <target> <x1> <y1> <x2> <y2> [duration_ms] [steps]
// All coordinates are normalized top-left ratios in 0.0..1.0.

let args = CommandLine.arguments
if args.count < 2 {
    fail("usage: xcprobe-sim-hid <tap|swipe> ...")
}

let cmd = args[1]
switch cmd {
case "tap":
    guard args.count >= 5,
          let nx = Double(args[3]),
          let ny = Double(args[4]) else {
        fail("usage: xcprobe-sim-hid tap <target> <nx> <ny> [hold_ms]")
    }
    let holdMs = args.count >= 6 ? (UInt32(args[5]) ?? 40) : 40
    let dev = findSimDevice(target: args[2])
    let conn = connectDTUHID(device: dev)
    sendDigitizerEvent(conn: conn, nx: nx, ny: ny, eventType: 0) // start
    usleep(holdMs * 1000)
    sendDigitizerEvent(conn: conn, nx: nx, ny: ny, eventType: 2) // end
    drain(conn: conn)
    print("{\"ok\":true,\"action\":\"tap\",\"nx\":\(nx),\"ny\":\(ny)}")

case "swipe":
    guard args.count >= 7,
          let x1 = Double(args[3]),
          let y1 = Double(args[4]),
          let x2 = Double(args[5]),
          let y2 = Double(args[6]) else {
        fail("usage: xcprobe-sim-hid swipe <target> <x1> <y1> <x2> <y2> [duration_ms] [steps]")
    }
    let durationMs = args.count >= 8 ? (Double(args[7]) ?? 280.0) : 280.0
    let steps = max(4, args.count >= 9 ? (Int(args[8]) ?? 16) : 16)
    let stepUs = UInt32(max(4_000.0, (durationMs * 1000.0) / Double(steps)))

    let dev = findSimDevice(target: args[2])
    let conn = connectDTUHID(device: dev)
    sendDigitizerEvent(conn: conn, nx: x1, ny: y1, eventType: 0) // start
    for i in 1..<steps {
        usleep(stepUs)
        let t = Double(i) / Double(steps)
        let cx = x1 + (x2 - x1) * t
        let cy = y1 + (y2 - y1) * t
        sendDigitizerEvent(conn: conn, nx: cx, ny: cy, eventType: 1) // position
    }
    usleep(stepUs)
    sendDigitizerEvent(conn: conn, nx: x2, ny: y2, eventType: 2) // end
    drain(conn: conn)
    print("{\"ok\":true,\"action\":\"swipe\",\"from\":[\(x1),\(y1)],\"to\":[\(x2),\(y2)],\"duration_ms\":\(durationMs)}")

case "key":
    guard args.count >= 4 else {
        fail("usage: xcprobe-sim-hid key <target> <return|escape|backspace|tab|space|up|down|left|right|code>")
    }
    let keyName = args[3]
    guard let code = usageCodeForKey(keyName) else {
        fail("unknown key '\(keyName)'")
    }
    let dev = findSimDevice(target: args[2])
    let conn = connectDTUHID(device: dev)
    sendKeyEvent(conn: conn, usageCode: code, down: true)
    usleep(35_000)
    sendKeyEvent(conn: conn, usageCode: code, down: false)
    drain(conn: conn)
    print("{\"ok\":true,\"action\":\"key\",\"key\":\"\(keyName)\",\"usage_code\":\(code)}")

case "paste":
    // Sends Cmd+V (LeftGUI=227 + V=25) so Simulator pastes UTF-8/Chinese text loaded via `simctl pbcopy`
    guard args.count >= 3 else {
        fail("usage: xcprobe-sim-hid paste <target>")
    }
    let dev = findSimDevice(target: args[2])
    let conn = connectDTUHID(device: dev)
    sendKeyEvent(conn: conn, usageCode: 227, down: true) // LeftGUI (Cmd) down
    usleep(30_000)
    sendKeyEvent(conn: conn, usageCode: 25, down: true)  // V down
    usleep(35_000)
    sendKeyEvent(conn: conn, usageCode: 25, down: false) // V up
    usleep(30_000)
    sendKeyEvent(conn: conn, usageCode: 227, down: false) // LeftGUI (Cmd) up
    drain(conn: conn)
    print("{\"ok\":true,\"action\":\"paste\"}")

default:
    fail("unknown command '\(cmd)' (expected tap, swipe, key, or paste)")
}
