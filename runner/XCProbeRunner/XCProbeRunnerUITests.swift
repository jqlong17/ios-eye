// XCProbeRunnerUITests.swift
// Ultra-lightweight, zero-dependency Swift HTTP Runner for physical iPhones & Simulators.
// Uses Apple's built-in Network.framework (NWListener) + private XCPointerEventPath for
// millisecond gesture injection + AXClientSwizzler to prevent large SwiftUI tree hangs.
//
// Drop into any Xcode UI Testing Bundle target and run:
//   xcodebuild test-without-building ... (or Run in Xcode), then forward port 22087 (iproxy 22087 22087)
//   and pass `--runner-url http://127.0.0.1:22087` to `xcprobe`.

import CryptoKit
import Foundation
import Network
import XCTest

// MARK: - Private XCTest Pointer Synthesis (Maestro-inspired, bypasses XCUIElement quiescence)

private struct XCPointerBridge {
    let path: NSObject
    var offset: TimeInterval

    static func touch(at point: CGPoint, offset: TimeInterval = 0) -> XCPointerBridge {
        let cls = objc_lookUpClass("XCPointerEventPath")!
        let alloced = cls.alloc() as! NSObject
        let sel = NSSelectorFromString("initForTouchAtPoint:offset:")
        typealias Fn = @convention(c) (NSObject, Selector, CGPoint, TimeInterval) -> NSObject
        let fn = unsafeBitCast(alloced.method(for: sel), to: Fn.self)
        return XCPointerBridge(path: fn(alloced, sel, point, offset), offset: offset)
    }

    static func textInput(offset: TimeInterval = 0) -> XCPointerBridge {
        let cls = objc_lookUpClass("XCPointerEventPath")!
        let alloced = cls.alloc() as! NSObject
        let sel = NSSelectorFromString("initForTextInput")
        typealias Fn = @convention(c) (NSObject, Selector) -> NSObject
        let fn = unsafeBitCast(alloced.method(for: sel), to: Fn.self)
        return XCPointerBridge(path: fn(alloced, sel), offset: offset)
    }

    mutating func moveTo(_ point: CGPoint, at newOffset: TimeInterval) {
        offset = newOffset
        let sel = NSSelectorFromString("moveToPoint:atOffset:")
        typealias Fn = @convention(c) (NSObject, Selector, CGPoint, TimeInterval) -> Void
        unsafeBitCast(path.method(for: sel), to: Fn.self)(path, sel, point, offset)
    }

    mutating func liftUp(at newOffset: TimeInterval) {
        offset = newOffset
        let sel = NSSelectorFromString("liftUpAtOffset:")
        typealias Fn = @convention(c) (NSObject, Selector, TimeInterval) -> Void
        unsafeBitCast(path.method(for: sel), to: Fn.self)(path, sel, offset)
    }

    mutating func typeText(_ text: String, speed: UInt64 = 60) {
        let sel = NSSelectorFromString("typeText:atOffset:typingSpeed:shouldRedact:")
        typealias Fn = @convention(c) (NSObject, Selector, NSString, TimeInterval, UInt64, Bool) -> Void
        unsafeBitCast(path.method(for: sel), to: Fn.self)(path, sel, text as NSString, offset, speed, false)
    }
}

private enum XCEventDispatcher {
    static func dispatch(name: String, path: XCPointerBridge) throws {
        let recCls = objc_lookUpClass("XCSynthesizedEventRecord")!
        let recAlloc = recCls.alloc() as! NSObject
        let initSel = NSSelectorFromString("initWithName:")
        typealias InitFn = @convention(c) (NSObject, Selector, NSString) -> NSObject
        let record = unsafeBitCast(recAlloc.method(for: initSel), to: InitFn.self)(recAlloc, initSel, name as NSString)

        let addSel = NSSelectorFromString("addPointerEventPath:")
        typealias AddFn = @convention(c) (NSObject, Selector, NSObject) -> Void
        unsafeBitCast(record.method(for: addSel), to: AddFn.self)(record, addSel, path.path)

        let daemonCls = objc_lookUpClass("XCTRunnerDaemonSession")!
        let sharedSel = NSSelectorFromString("sharedSession")
        typealias SharedFn = @convention(c) (AnyClass, Selector) -> NSObject
        let session = unsafeBitCast(class_getMethodImplementation(object_getClass(daemonCls), sharedSel), to: SharedFn.self)(daemonCls, sharedSel)

        let sem = DispatchSemaphore(value: 0)
        var synthError: NSError?
        let synthSel = NSSelectorFromString("synthesizeEvent:completion:")
        typealias SynthFn = @convention(c) (NSObject, Selector, NSObject, @escaping @convention(block) (NSError?) -> Void) -> Void
        unsafeBitCast(session.method(for: synthSel), to: SynthFn.self)(session, synthSel, record) { err in
            synthError = err
            sem.signal()
        }
        _ = sem.wait(timeout: .now() + .seconds(10))
        if let err = synthError {
            throw err
        }
    }
}

// MARK: - AXClientSwizzler (caps snapshot depth to keep huge SwiftUI trees fast)

private var _axMaxDepth: Int = 50

private enum AXClientSwizzler {
    static let installOnce: Void = {
        guard let cls: AnyClass = objc_getClass("XCAXClient_iOS") as? AnyClass else { return }
        let sel = Selector(("defaultParameters"))
        guard let orig = class_getInstanceMethod(cls, sel),
              let repl = class_getInstanceMethod(AXStandin.self, #selector(AXStandin.swizzledDefaultParameters))
        else { return }
        method_exchangeImplementations(orig, repl)
    }()
}

@objc private final class AXStandin: NSObject {
    @objc func swizzledDefaultParameters() -> NSDictionary {
        let sel = #selector(swizzledDefaultParameters)
        typealias Fn = @convention(c) (NSObject, Selector) -> NSDictionary
        let imp = class_getMethodImplementation(AXStandin.self, sel)
        let origDict = unsafeBitCast(imp, to: Fn.self)(self, Selector(("defaultParameters")))
        let mutable = origDict.mutableCopy() as! NSMutableDictionary
        mutable["maxDepth"] = _axMaxDepth
        return mutable
    }
}

// MARK: - Minimal HTTP Server over Network.framework (zero external SPM deps)

private struct HTTPReq {
    let method: String
    let path: String
    let body: Data
}

private final class MinimalHTTPServer {
    private let port: UInt16
    private let handler: (HTTPReq) -> (Int, String, Data)
    private var listener: NWListener?

    init(port: UInt16, handler: @escaping (HTTPReq) -> (Int, String, Data)) {
        self.port = port
        self.handler = handler
    }

    func start() throws {
        let nwPort = NWEndpoint.Port(rawValue: port)!
        let listener = try NWListener(using: .tcp, on: nwPort)
        self.listener = listener
        listener.newConnectionHandler = { [weak self] conn in
            self?.handle(conn)
        }
        listener.start(queue: DispatchQueue(label: "xcprobe.runner.http", attributes: .concurrent))
    }

    private func handle(_ conn: NWConnection) {
        conn.start(queue: DispatchQueue(label: "xcprobe.runner.conn"))
        conn.receive(minimumIncompleteLength: 1, maximumLength: 1_048_576) { [weak self] data, _, _, _ in
            guard let self, let data, let req = Self.parseRequest(data) else {
                conn.cancel()
                return
            }
            let (status, contentType, body) = self.handler(req)
            let statusText = status == 200 ? "OK" : (status == 400 ? "Bad Request" : "Error")
            let header = "HTTP/1.1 \(status) \(statusText)\r\nContent-Type: \(contentType)\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n"
            var resp = Data(header.utf8)
            resp.append(body)
            conn.send(content: resp, completion: .contentProcessed { _ in
                conn.cancel()
            })
        }
    }

    private static func parseRequest(_ data: Data) -> HTTPReq? {
        let sep = Data("\r\n\r\n".utf8)
        guard let range = data.range(of: sep) else { return nil }
        let headerData = data[..<range.lowerBound]
        let bodyData = data[range.upperBound...]
        guard let headerStr = String(data: headerData, encoding: .utf8),
              let firstLine = headerStr.components(separatedBy: "\r\n").first else { return nil }
        let parts = firstLine.split(separator: " ")
        guard parts.count >= 2 else { return nil }
        let pathOnly = String(parts[1]).split(separator: "?").first.map(String.init) ?? "/"
        return HTTPReq(method: String(parts[0]), path: pathOnly, body: Data(bodyData))
    }
}

// MARK: - XCTest Runner Entrypoint

final class XCProbeRunnerUITests: XCTestCase {
    private var server: MinimalHTTPServer?

    func testRunXCProbeDaemon() throws {
        _ = AXClientSwizzler.installOnce
        let port = UInt16(ProcessInfo.processInfo.environment["XCPROBE_PORT"] ?? "") ?? 22087

        let srv = MinimalHTTPServer(port: port) { [weak self] req in
            guard let self else { return (500, "application/json", Data("{\"error\":\"deallocated\"}".utf8)) }
            return self.route(req)
        }
        try srv.start()
        self.server = srv
        NSLog("[XCProbeRunner] listening on 127.0.0.1:%u", port)

        // Keep the XCUITest daemon alive until cancelled by host
        let keepAlive = expectation(description: "XCProbeRunner daemon")
        wait(for: [keepAlive], timeout: 60 * 60 * 12)
    }

    private func route(_ req: HTTPReq) -> (Int, String, Data) {
        let screenSize = DispatchQueue.main.sync {
            XCUIApplication(bundleIdentifier: "com.apple.springboard").frame.size
        }

        switch (req.method, req.path) {
        case ("GET", "/status"):
            return jsonResp(200, [
                "ok": true,
                "runner": "XCProbeRunner",
                "screen": ["w": screenSize.width, "h": screenSize.height],
            ])

        case ("GET", "/screenshot"):
            let png = DispatchQueue.main.sync { XCUIScreen.main.screenshot().pngRepresentation }
            return (200, "image/png", png)

        case ("GET", "/isScreenStatic"):
            let isStatic = DispatchQueue.main.sync { () -> Bool in
                let h1 = SHA256.hash(data: XCUIScreen.main.screenshot().pngRepresentation)
                let h2 = SHA256.hash(data: XCUIScreen.main.screenshot().pngRepresentation)
                return h1 == h2
            }
            return jsonResp(200, ["isScreenStatic": isStatic])

        case ("POST", "/touch"):
            guard let obj = try? JSONSerialization.jsonObject(with: req.body) as? [String: Any],
                  let nx = obj["nx"] as? Double,
                  let ny = obj["ny"] as? Double else {
                return jsonResp(400, ["error": "expected {nx, ny, duration?}"])
            }
            let dur = (obj["duration"] as? Double) ?? 0.04
            let pt = CGPoint(x: nx * screenSize.width, y: ny * screenSize.height)
            do {
                var p = XCPointerBridge.touch(at: pt, offset: 0)
                p.liftUp(at: dur)
                try XCEventDispatcher.dispatch(name: "xcprobe.touch", path: p)
                return jsonResp(200, ["ok": true, "x": pt.x, "y": pt.y])
            } catch {
                return jsonResp(500, ["error": error.localizedDescription])
            }

        case ("POST", "/swipe"):
            guard let obj = try? JSONSerialization.jsonObject(with: req.body) as? [String: Any],
                  let start = obj["start"] as? [String: Double],
                  let end = obj["end"] as? [String: Double],
                  let sx = start["nx"], let sy = start["ny"],
                  let ex = end["nx"], let ey = end["ny"] else {
                return jsonResp(400, ["error": "expected {start:{nx,ny}, end:{nx,ny}, duration?}"])
            }
            let dur = max(0.05, (obj["duration"] as? Double) ?? 0.28)
            let p1 = CGPoint(x: sx * screenSize.width, y: sy * screenSize.height)
            let p2 = CGPoint(x: ex * screenSize.width, y: ey * screenSize.height)
            do {
                var p = XCPointerBridge.touch(at: p1, offset: 0)
                p.moveTo(p2, at: dur)
                p.liftUp(at: dur + 0.02)
                try XCEventDispatcher.dispatch(name: "xcprobe.swipe", path: p)
                return jsonResp(200, ["ok": true])
            } catch {
                return jsonResp(500, ["error": error.localizedDescription])
            }

        case ("POST", "/inputText"):
            guard let obj = try? JSONSerialization.jsonObject(with: req.body) as? [String: Any],
                  let text = obj["text"] as? String else {
                return jsonResp(400, ["error": "expected {text, typingSpeed?}"])
            }
            let speed = UInt64((obj["typingSpeed"] as? Int) ?? 60)
            do {
                var p = XCPointerBridge.textInput(offset: 0)
                p.typeText(text, speed: speed)
                try XCEventDispatcher.dispatch(name: "xcprobe.inputText", path: p)
                return jsonResp(200, ["ok": true])
            } catch {
                return jsonResp(500, ["error": error.localizedDescription])
            }

        case ("GET", "/viewHierarchy"):
            let tree = DispatchQueue.main.sync { () -> [String: Any] in
                let app = XCUIApplication()
                return [
                    "bundle": Bundle.main.bundleIdentifier ?? "",
                    "frame": ["w": app.frame.width, "h": app.frame.height],
                    "debugDescription": app.debugDescription,
                ]
            }
            return jsonResp(200, tree)

        default:
            return jsonResp(404, ["error": "not found: \(req.method) \(req.path)"])
        }
    }

    private func jsonResp(_ code: Int, _ dict: [String: Any]) -> (Int, String, Data) {
        let data = (try? JSONSerialization.data(withJSONObject: dict, options: [])) ?? Data("{}".utf8)
        return (code, "application/json", data)
    }
}
