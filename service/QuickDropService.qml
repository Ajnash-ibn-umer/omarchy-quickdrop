import QtQuick
import Quickshell
import Quickshell.Io

Item {
  id: root

  property var shell: null
  property var manifest: null

  readonly property string sourceDir: manifest && manifest.__sourceDir ? String(manifest.__sourceDir) : ""
  readonly property string controllerPath: sourceDir === "" ? "" : sourceDir + "/bin/quickdrop-controller"

  property bool ready: false
  property string phase: "starting"
  property string lastError: ""
  property string actionStatus: ""
  property var daemon: ({})
  property var protocols: ({})
  property var devices: []
  property var incoming: null
  property var transfers: []

  property var selectedPaths: []
  property string payloadLabel: ""
  property string payloadSource: ""
  property string pendingTargetDeviceId: ""

  readonly property bool choosing: chooserProcess.running
  readonly property bool busy: choosing || rpcProcess.running
  readonly property bool scanning: !!(daemon && daemon.scanning === true)
  readonly property bool discoverable: daemon && daemon.visible !== undefined ? Boolean(daemon.visible) : true
  readonly property int onlineDeviceCount: {
    var count = 0
    if (!(devices instanceof Array)) return 0
    for (let i = 0; i < devices.length; i++) {
      if (devices[i] && devices[i].online === true) count++
    }
    return count
  }
  readonly property bool hasActiveTransfer: {
    if (!(transfers instanceof Array)) return false
    for (let i = 0; i < transfers.length; i++) {
      let tState = String(transfers[i] && transfers[i].state || "")
      if (tState === "preparing" || tState === "waiting" || tState === "transferring") return true
    }
    return false
  }

  property bool _intentionalStop: false
  property bool _restartRequested: false
  property int _restartAttempt: 0
  property var _rpcQueue: []
  property var _currentRpc: null
  property string _rpcOutput: ""
  property string _rpcError: ""
  property bool _rpcTimedOut: false
  property bool _snapshotQueued: false
  property int _snapshotFailures: 0
  property string _chooserMode: ""
  property string _chooserOutput: ""
  property string _chooserError: ""
  property var _notifiedRequests: ({})

  function concise(text) {
    var value = String(text || "").replace(/\s+/g, " ").trim()
    return value.length > 180 ? value.substring(0, 177) + "..." : value
  }

  function safeRemote(text) {
    return String(text || "Unknown device")
      .replace(/[\u0000-\u001f\u007f]/g, " ")
      .replace(/[<>&]/g, "")
      .replace(/\s+/g, " ")
      .trim()
      .substring(0, 120)
  }

  function formatBytes(value) {
    var bytes = Number(value || 0)
    if (!isFinite(bytes) || bytes < 0) bytes = 0
    var units = ["B", "KB", "MB", "GB", "TB"]
    var index = 0
    while (bytes >= 1024 && index < units.length - 1) {
      bytes /= 1024
      index++
    }
    var precision = index === 0 ? 0 : (bytes >= 10 ? 1 : 2)
    return bytes.toFixed(precision) + " " + units[index]
  }

  function baseName(path) {
    var parts = String(path || "").split("/")
    return parts.length > 0 ? parts[parts.length - 1] : String(path || "")
  }

  function startDaemon() {
    if (controllerPath === "" || daemonProcess.running) return
    _intentionalStop = false
    ready = false
    phase = "starting"
    daemonProcess.command = ["setpriv", "--pdeathsig", "TERM", controllerPath, "daemon"]
    daemonProcess.running = true
  }

  function scheduleRestart(immediate) {
    if (_intentionalStop || controllerPath === "") return
    var delay = immediate === true ? 200 : Math.min(30000, 1000 * Math.pow(2, Math.min(_restartAttempt, 5)))
    _restartAttempt++
    restartTimer.interval = delay
    restartTimer.restart()
  }

  function restartDaemon() {
    _restartRequested = true
    _intentionalStop = false
    ready = false
    phase = "restarting"
    _rpcQueue = []
    _snapshotQueued = false
    if (rpcProcess.running) rpcProcess.running = false
    if (daemonProcess.running) daemonProcess.running = false
    else scheduleRestart(true)
  }

  function handleDaemonLine(line) {
    var parsed = null
    try {
      parsed = JSON.parse(String(line || ""))
    } catch (error) {
      lastError = concise(line)
      return
    }
    if (parsed && parsed.event === "ready" && parsed.ok === true) {
      ready = true
      phase = "running"
      lastError = ""
      _restartAttempt = 0
      startupTimeout.stop()
      queueSnapshot()
      return
    }
    if (parsed && parsed.ok === false && parsed.error) {
      lastError = concise(parsed.error.message || "QuickDrop controller failed")
    }
  }

  function queueRpc(kind, args, successMessage, clearPayloadAfter) {
    if (!ready) {
      if (kind !== "snapshot") {
        lastError = "QuickDrop service is not ready"
        actionStatusTimer.restart()
      }
      return
    }
    if (kind === "snapshot") {
      if (_snapshotQueued || (_currentRpc && _currentRpc.kind === "snapshot")) return
      _snapshotQueued = true
    }
    var queue = _rpcQueue.slice()
    queue.push({
      kind: kind,
      args: args,
      successMessage: successMessage || "",
      clearPayloadAfter: clearPayloadAfter === true
    })
    _rpcQueue = queue
    runNextRpc()
  }

  function queueSnapshot() {
    queueRpc("snapshot", ["snapshot"], "", false)
  }

  function runNextRpc() {
    if (rpcProcess.running || _currentRpc || _rpcQueue.length === 0 || controllerPath === "") return
    var queue = _rpcQueue.slice()
    _currentRpc = queue.shift()
    _rpcQueue = queue
    _rpcOutput = ""
    _rpcError = ""
    _rpcTimedOut = false
    rpcProcess.command = [controllerPath].concat(_currentRpc.args)
    rpcProcess.running = true
    rpcTimeout.restart()
  }

  function finishRpc() {
    rpcTimeout.stop()
    var current = _currentRpc
    _currentRpc = null
    if (!current) {
      runNextRpc()
      return
    }
    if (current.kind === "snapshot") _snapshotQueued = false

    var raw = String(_rpcOutput || rpcStdout.text || "").trim()
    var response = parseJsonSafe(raw)

    if (_rpcTimedOut || !response || response.ok !== true) {
      handleRpcError(current, raw, response)
    } else if (current.kind === "snapshot") {
      _snapshotFailures = 0
      applySnapshot(response.result)
    } else {
      if (current.clearPayloadAfter) clearPayload()
      lastError = ""
      actionStatus = current.successMessage
      if (actionStatus !== "") actionStatusTimer.restart()
      queueSnapshot()
    }
    runNextRpc()
  }

  function parseJsonSafe(raw) {
    if (raw === "") return null
    try {
      return JSON.parse(raw)
    } catch (error) {
      return null
    }
  }

  function handleRpcError(current, raw, response) {
    var message = _rpcTimedOut
      ? "Controller request timed out"
      : (response && response.error ? String(response.error.message || "Controller request failed") : concise(_rpcError || raw || "Controller request failed"))
    if (current.kind === "snapshot") {
      _snapshotFailures++
      if (_snapshotFailures >= 3 && daemonProcess.running) restartDaemon()
      return
    }
    lastError = concise(message)
    actionStatus = ""
    actionStatusTimer.restart()
  }

  function applySnapshot(snapshot) {
    if (!snapshot || !snapshot.daemon || !(snapshot.devices instanceof Array) || !(snapshot.transfers instanceof Array)) {
      lastError = "Controller returned an invalid snapshot"
      return
    }
    var previousRequest = incoming && incoming.id ? String(incoming.id) : ""
    daemon = snapshot.daemon
    protocols = snapshot.protocols || ({})
    devices = snapshot.devices
    incoming = snapshot.incoming || null
    transfers = snapshot.transfers
    ready = String(snapshot.daemon.status || "") === "running"
    phase = ready ? "running" : String(snapshot.daemon.status || "starting")
    if (incoming && incoming.id && String(incoming.id) !== previousRequest) notifyIncoming(incoming)
  }

  function notifyIncoming(request) {
    var id = String(request.id || "")
    if (id === "" || _notifiedRequests[id]) return
    var next = ({})
    for (let key in _notifiedRequests) next[key] = _notifiedRequests[key]
    next[id] = true
    _notifiedRequests = next

    var protoLabel = String(request.protocol || "") === "airdrop" ? "AirDrop" : "Quick Share"
    var sender = safeRemote(request.senderName)
    var count = Number(request.fileCount || 0)
    var pinSuffix = request.pinCode ? " (PIN " + safeRemote(request.pinCode) + ")" : ""
    var body = request.textPreview
      ? protoLabel + " text from " + sender
      : protoLabel + ": " + formatBytes(request.totalBytes) + " in " + count + (count === 1 ? " file" : " files") + " from " + sender + pinSuffix
    Quickshell.execDetached([
      "omarchy-notification-send",
      "--app-name", "QuickDrop",
      "--urgency", "normal",
      "--glyph", "󰒗",
      "--exec", "omarchy-shell -q shell summon ajn-ash.quickdrop",
      "Incoming QuickDrop transfer",
      body
    ])
  }

  function scan() {
    queueRpc("scan", ["scan"], "Searching Quick Share & AirDrop devices...", false)
  }

  function stopScan() {
    queueRpc("stop-scan", ["stop-scan"], "", false)
  }

  function toggleVisibility() {
    var nextVisible = !discoverable
    var msg = nextVisible ? "Visible to nearby devices" : "Hidden from nearby devices"
    queueRpc("visibility", ["set-visibility", "--visible", nextVisible ? "true" : "false"], msg, false)
  }

  function checkAirdrop() {
    queueRpc("check-airdrop", ["check-airdrop"], "Rechecked AirDrop status", false)
  }

  function chooseFiles(targetDeviceId) {
    startChooser("files", targetDeviceId)
  }

  function chooseFolder(targetDeviceId) {
    startChooser("folder", targetDeviceId)
  }

  function startChooser(mode, targetDeviceId) {
    if (chooserProcess.running) return
    _chooserMode = mode
    pendingTargetDeviceId = targetDeviceId ? String(targetDeviceId) : ""
    _chooserOutput = ""
    _chooserError = ""
    chooserProcess.command = mode === "folder"
      ? ["omarchy-file-select", "--title", "Send folder with QuickDrop", "--directory"]
      : ["omarchy-file-select", "--title", "Send files with QuickDrop", "--multiple"]
    chooserProcess.running = true
  }

  function finishChooser(exitCode) {
    if (exitCode === 1) {
      pendingTargetDeviceId = ""
      return
    }
    if (exitCode !== 0) {
      pendingTargetDeviceId = ""
      lastError = concise(_chooserError || "File chooser failed")
      actionStatusTimer.restart()
      return
    }
    var lines = String(_chooserOutput || chooserStdout.text || "").replace(/\r/g, "").split("\n")
    var paths = []
    for (let i = 0; i < lines.length; i++) {
      if (lines[i].length > 0) paths.push(lines[i])
    }
    if (paths.length === 0) {
      pendingTargetDeviceId = ""
      return
    }

    selectedPaths = paths
    payloadSource = ""
    payloadLabel = _chooserMode === "folder"
      ? "Folder: " + baseName(paths[0])
      : (paths.length === 1 ? baseName(paths[0]) : paths.length + " files selected")

    if (pendingTargetDeviceId !== "") {
      let target = pendingTargetDeviceId
      pendingTargetDeviceId = ""
      sendToDevice(target)
    } else {
      scan()
    }
    Quickshell.execDetached(["omarchy-shell", "-q", "shell", "summon", "ajn-ash.quickdrop"])
  }

  function clearPayload() {
    selectedPaths = []
    payloadLabel = ""
    payloadSource = ""
  }

  function sanitizeStagedPath(raw) {
    if (typeof raw !== "string") return ""
    let cleaned = raw.replace(/[\u0000-\u001f\u007f]/g, "")
    if (cleaned.length === 0 || cleaned.charAt(0) !== "/") return ""
    return cleaned
  }

  function stagePathsJson(pathsJson) {
    let parsed = parseJsonSafe(String(pathsJson || ""))
    if (!(parsed instanceof Array)) return false
    let valid = []
    for (let i = 0; i < parsed.length && valid.length < 512; i++) {
      let item = sanitizeStagedPath(parsed[i])
      if (item !== "") valid.push(item)
    }
    if (valid.length === 0) return false
    selectedPaths = valid
    payloadSource = "flea"
    payloadLabel = valid.length === 1 ? baseName(valid[0]) : valid.length + " items selected"
    actionStatus = "Selected from Flea — choose a nearby device"
    actionStatusTimer.restart()
    scan()
    return true
  }

  function sendToDevice(deviceId) {
    var target = String(deviceId || "")
    if (target === "" || selectedPaths.length === 0) return
    var args = ["send", "--device", target]
    for (let i = 0; i < selectedPaths.length; i++) {
      args.push("--path", String(selectedPaths[i]))
    }
    queueRpc("send", args, "Connecting to device...", true)
  }

  function acceptRequest(id) {
    var reqId = String(id || "")
    if (incoming && String(incoming.id) === reqId) incoming = null
    queueRpc("accept", ["accept", "--request", reqId], "Transfer accepted", false)
  }

  function declineRequest(id) {
    var reqId = String(id || "")
    if (incoming && String(incoming.id) === reqId) incoming = null
    queueRpc("decline", ["decline", "--request", reqId], "Transfer declined", false)
  }

  function cancelTransfer(id) {
    queueRpc("cancel", ["cancel", "--transfer", String(id || "")], "Cancelling transfer", false)
  }

  onControllerPathChanged: if (controllerPath !== "") launchTimer.restart()

  Component.onDestruction: {
    _intentionalStop = true
    restartTimer.stop()
    if (rpcProcess.running) rpcProcess.running = false
    if (chooserProcess.running) chooserProcess.running = false
    if (daemonProcess.running) daemonProcess.running = false
  }

  Timer {
    id: launchTimer
    interval: 100
    repeat: false
    onTriggered: root.startDaemon()
  }

  Timer {
    id: restartTimer
    interval: 1000
    repeat: false
    onTriggered: root.startDaemon()
  }

  Timer {
    id: startupTimeout
    interval: 12000
    repeat: false
    onTriggered: {
      if (!root.ready && daemonProcess.running) {
        root.lastError = "QuickDrop daemon did not become ready"
        daemonProcess.running = false
      }
    }
  }

  Timer {
    id: pollTimer
    interval: (root.incoming || root.hasActiveTransfer || root.scanning) ? 450 : 1800
    repeat: true
    running: root.ready
    triggeredOnStart: true
    onTriggered: root.queueSnapshot()
  }

  Timer {
    id: rpcTimeout
    interval: 15000
    repeat: false
    onTriggered: {
      if (rpcProcess.running) {
        root._rpcTimedOut = true
        rpcProcess.running = false
      }
    }
  }

  Timer {
    id: actionStatusTimer
    interval: 3500
    repeat: false
    onTriggered: root.actionStatus = ""
  }

  Process {
    id: daemonProcess
    command: []
    running: false
    stdout: SplitParser { onRead: line => root.handleDaemonLine(line) }
    stderr: SplitParser {
      onRead: function(line) {
        var value = root.concise(line)
        if (value !== "" && !root.ready) root.lastError = value
      }
    }
    onStarted: {
      root.phase = "starting"
      startupTimeout.restart()
    }
    onExited: function() {
      startupTimeout.stop()
      root.ready = false
      root.phase = "stopped"
      root.daemon = ({})
      root.protocols = ({})
      root.devices = []
      root.incoming = null
      root.transfers = []
      root._rpcQueue = []
      root._snapshotQueued = false
      if (root._intentionalStop) return
      var immediate = root._restartRequested
      root._restartRequested = false
      root.scheduleRestart(immediate)
    }
  }

  Process {
    id: rpcProcess
    command: []
    running: false
    stdout: StdioCollector {
      id: rpcStdout
      waitForEnd: true
      onStreamFinished: root._rpcOutput = text
    }
    stderr: StdioCollector {
      waitForEnd: true
      onStreamFinished: root._rpcError = text
    }
    onExited: function() { root.finishRpc() }
  }

  Process {
    id: chooserProcess
    command: []
    running: false
    stdout: StdioCollector {
      id: chooserStdout
      waitForEnd: true
      onStreamFinished: root._chooserOutput = text
    }
    stderr: StdioCollector {
      waitForEnd: true
      onStreamFinished: root._chooserError = text
    }
    onExited: function(exitCode) { root.finishChooser(exitCode) }
  }
}
