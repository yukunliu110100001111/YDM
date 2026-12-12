// YDM for Safari: native side of the Safari Web Extension.
//
// Safari delivers `browser.runtime.sendNativeMessage(...)` calls from the
// extension to this handler (inside the app extension). Each message is the
// same JSON envelope the Chrome/Firefox native host forwards: it is sent as
// one line to YDM's Unix socket and YDM's one-line JSON reply is returned.
// If YDM is not running it is launched in the background first.
//
// The extension is sandboxed; the entitlement
// com.apple.security.temporary-exception.files.home-relative-path.read-write
// for "/Library/Application Support/YDM/" lets it reach the socket.

import AppKit
import Foundation
import SafariServices
import os.log

private let appBundleID = "app.ydm.desktop"
private let protocolVersion = 1
private let launchTimeout: TimeInterval = 15
private let log = OSLog(subsystem: "app.ydm.desktop.safari", category: "native")

/// The real home directory (NSHomeDirectory() is the sandbox container).
private func realHome() -> String {
    if let pw = getpwuid(getuid()), let dir = pw.pointee.pw_dir {
        return String(cString: dir)
    }
    return NSHomeDirectory()
}

private let socketPath = realHome() + "/Library/Application Support/YDM/ydm.sock"

private func errorReply(_ code: String, _ message: String) -> [String: Any] {
    ["ok": false, "v": protocolVersion, "code": code, "error": message]
}

/// Connect to a Unix socket; returns the file descriptor or nil.
private func connectSocket(_ path: String) -> Int32? {
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    if fd < 0 { return nil }
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8)
    let capacity = MemoryLayout.size(ofValue: addr.sun_path)
    guard bytes.count < capacity else {
        close(fd)
        return nil
    }
    withUnsafeMutableBytes(of: &addr.sun_path) { buf in
        buf.copyBytes(from: bytes)
        buf[bytes.count] = 0
    }
    let len = socklen_t(MemoryLayout<sockaddr_un>.size)
    let rc = withUnsafePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, len) }
    }
    if rc != 0 {
        close(fd)
        return nil
    }
    var tv = timeval(tv_sec: 30, tv_usec: 0)
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
    return fd
}

/// Start YDM in the background and wait for its socket.
private func launchAndConnect() -> Int32? {
    guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: appBundleID) else {
        return nil
    }
    let config = NSWorkspace.OpenConfiguration()
    config.activates = false
    let done = DispatchSemaphore(value: 0)
    NSWorkspace.shared.openApplication(at: url, configuration: config) { _, _ in done.signal() }
    _ = done.wait(timeout: .now() + 5)
    let deadline = Date().addingTimeInterval(launchTimeout)
    while Date() < deadline {
        if let fd = connectSocket(socketPath) { return fd }
        Thread.sleep(forTimeInterval: 0.2)
    }
    return nil
}

/// Send one JSON line to YDM and read its one-line reply.
func forwardToYDM(_ message: Any?) -> [String: Any] {
    guard let message = message, JSONSerialization.isValidJSONObject(message),
          var data = try? JSONSerialization.data(withJSONObject: message) else {
        return errorReply("bad_request", "message is not a JSON object")
    }
    guard let fd = connectSocket(socketPath) ?? launchAndConnect() else {
        return errorReply("app_unavailable", "YDM is not reachable")
    }
    defer { close(fd) }
    data.append(0x0A)
    let sent = data.withUnsafeBytes { buf -> Bool in
        var off = 0
        while off < buf.count {
            let n = write(fd, buf.baseAddress! + off, buf.count - off)
            if n <= 0 { return false }
            off += n
        }
        return true
    }
    if !sent { return errorReply("app_unavailable", "could not write to YDM") }
    var reply = Data()
    var chunk = [UInt8](repeating: 0, count: 4096)
    while reply.count < (1 << 20) {
        let n = read(fd, &chunk, chunk.count)
        if n <= 0 { break }
        reply.append(contentsOf: chunk[0..<n])
        if chunk[0..<n].contains(0x0A) { break }
    }
    if let nl = reply.firstIndex(of: 0x0A) { reply = reply.prefix(upTo: nl) }
    guard let obj = try? JSONSerialization.jsonObject(with: reply) as? [String: Any] else {
        return errorReply("failed", "invalid reply from YDM")
    }
    return obj
}

class SafariWebExtensionHandler: NSObject, NSExtensionRequestHandling {
    func beginRequest(with context: NSExtensionContext) {
        let request = context.inputItems.first as? NSExtensionItem
        // "message" is the value of SFExtensionMessageKey (macOS 11+).
        let message = request?.userInfo?["message"]
        // Socket I/O may block (launching YDM): keep it off Safari's thread.
        DispatchQueue.global(qos: .userInitiated).async {
            let reply = forwardToYDM(message)
            os_log("forwarded %{public}@", log: log, type: .debug, String(describing: reply["ok"] ?? "?"))
            let response = NSExtensionItem()
            response.userInfo = ["message": reply]
            context.completeRequest(returningItems: [response], completionHandler: nil)
        }
    }
}
