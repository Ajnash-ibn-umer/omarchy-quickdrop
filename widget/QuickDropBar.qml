import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui

Panel {
  id: root

  moduleName: "ajn-ash.quickdrop"
  ipcTarget: "ajn-ash.quickdrop"
  manageIpc: false

  Commons.Translations { id: strings; directory: Qt.resolvedUrl("../i18n") }

  readonly property var quickdrop: bar && bar.shell ? bar.shell.serviceFor("ajn-ash.quickdrop") : null
  readonly property color foreground: bar && bar.foreground !== undefined ? bar.foreground : Commons.Color.foreground
  readonly property color urgent: bar && bar.urgent !== undefined ? bar.urgent : Commons.Color.urgent
  readonly property color dim: Qt.darker(foreground, 1.55)
  readonly property color barIconColor: quickdrop && quickdrop.incoming
    ? urgent
    : (quickdrop && quickdrop.ready ? barForeground : Qt.darker(barForeground, 1.65))
  readonly property string fontFamily: bar && bar.fontFamily ? bar.fontFamily : Style.font.family
  readonly property bool payloadReady: !!(quickdrop && quickdrop.selectedPaths && quickdrop.selectedPaths.length > 0)

  property string protocolFilter: "all"

  readonly property var nearbyDevices: {
    var list = []
    if (!quickdrop || !(quickdrop.devices instanceof Array)) return list
    for (let i = 0; i < quickdrop.devices.length; i++) {
      let dev = quickdrop.devices[i]
      if (!dev || dev.online !== true) continue
      if (protocolFilter === "all" || String(dev.protocol || "") === protocolFilter) {
        list.push(dev)
      }
    }
    return list
  }

  readonly property var visibleTransfers: {
    if (!quickdrop || !(quickdrop.transfers instanceof Array)) return []
    return quickdrop.transfers.slice(0, 6)
  }

  function closeForChooser(kind, targetDeviceId) {
    close()
    if (!quickdrop) return
    if (kind === "folder") quickdrop.chooseFolder(targetDeviceId)
    else quickdrop.chooseFiles(targetDeviceId)
  }

  function deviceGlyph(category) {
    var value = String(category || "")
    if (value === "phone") return "󰄜"
    if (value === "tablet") return "󰓶"
    if (value === "laptop") return "󰌢"
    return "󰠕"
  }

  function protocolGlyph(protocol) {
    return String(protocol || "") === "airdrop" ? "󰀵" : "󰀲"
  }

  function protocolLabel(protocol) {
    return String(protocol || "") === "airdrop"
      ? strings.t("protocol.airdrop")
      : strings.t("protocol.quickshare")
  }

  function stateLabel(tState) {
    var value = String(tState || "")
    if (value === "preparing") return "CONNECTING"
    if (value === "waiting") return "WAITING PIN"
    if (value === "transferring") return "TRANSFERRING"
    if (value === "completed") return "COMPLETE"
    if (value === "declined") return "DECLINED"
    if (value === "cancelled") return "CANCELLED"
    if (value === "failed") return "FAILED"
    return value.toUpperCase()
  }

  function transferMeta(transfer) {
    if (!transfer) return ""
    var direction = String(transfer.direction || "") === "incoming" ? "FROM " : "TO "
    var peer = String(transfer.peerName || "Unknown device")
    var proto = protocolLabel(transfer.protocol)
    var sizeText = quickdrop ? quickdrop.formatBytes(transfer.totalBytes) : ""
    var pin = transfer.pinCode ? "  ·  PIN " + String(transfer.pinCode) : ""
    return proto + "  ·  " + direction + peer + "  ·  " + sizeText + pin
  }

  function transferProgress(transfer) {
    if (!transfer) return 0
    var total = Number(transfer.totalBytes || 0)
    if (total <= 0) return String(transfer.state || "") === "completed" ? 1 : 0
    return Math.max(0, Math.min(1, Number(transfer.transferredBytes || 0) / total))
  }

  function isTransferActive(transfer) {
    var tState = String(transfer && transfer.state || "")
    return tState === "preparing" || tState === "waiting" || tState === "transferring"
  }

  function heroMetaText() {
    if (!quickdrop) return strings.t("hero.starting")
    if (!quickdrop.ready) return String(quickdrop.phase || strings.t("hero.starting")).toUpperCase()
    return quickdrop.scanning ? "SCANNING NEARBY..." : strings.t("hero.ready")
  }

  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  onOpenedChanged: if (opened) {
    if (quickdrop) quickdrop.queueSnapshot()
    Qt.callLater(function() { keyCatcher.forceActiveFocus() })
  }

  ShellIpc {
    target: root.ipcTarget
    function open(): void { root.open() }
    function close(): void { root.close() }
    function show(): void { root.open() }
    function hide(): void { root.close() }
    function toggle(): void { root.toggle() }
    function scan(): string { if (root.quickdrop) root.quickdrop.scan(); return "ok" }
    function clearPayload(): void { if (root.quickdrop) root.quickdrop.clearPayload() }
    function stagePaths(pathsJson: string): string {
      if (!root.quickdrop) return "error"
      let ok = root.quickdrop.stagePathsJson(pathsJson)
      if (ok) root.open()
      return ok ? "ok" : "error"
    }
  }

  BarIconButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    iconComponent: Component {
      Item {
        Text {
          anchors.centerIn: parent
          text: "󰒗"
          color: root.barIconColor
          font.family: root.fontFamily
          font.pixelSize: Style.space(13)
          textFormat: Text.PlainText

          SequentialAnimation on opacity {
            running: !!(root.quickdrop && (root.quickdrop.incoming !== null || root.quickdrop.scanning))
            loops: Animation.Infinite
            NumberAnimation { to: 0.45; duration: Style.duration(550); easing.type: Easing.InOutQuad }
            NumberAnimation { to: 1.0; duration: Style.duration(550); easing.type: Easing.InOutQuad }
          }
        }
      }
    }
    onPressed: function(buttonCode) {
      if (buttonCode === Qt.MiddleButton) {
        if (root.quickdrop) root.quickdrop.scan()
      } else {
        root.toggle()
      }
    }
  }

  KeyboardPanel {
    id: panel
    anchorItem: button
    owner: root
    bar: root.bar
    open: root.opened
    focusTarget: keyCatcher
    contentWidth: panel.fittedContentWidth(Style.space(400))
    contentHeight: panel.fittedContentHeight(contentColumn.implicitHeight, Style.space(640))

    PanelKeyCatcher {
      id: keyCatcher
      anchors.fill: parent
      onCloseRequested: root.close()
      onTabRequested: function(direction) { root.switchPanel(direction) }
      onTextKey: function(text) {
        if (!root.quickdrop) return
        var key = String(text || "").toLowerCase()
        if (key === "r") root.quickdrop.scan()
        else if (key === "f") root.closeForChooser("files", "")
        else if (key === "d") root.closeForChooser("folder", "")
      }

      Flickable {
        id: panelFlick
        anchors.fill: parent
        contentWidth: width
        contentHeight: contentColumn.implicitHeight
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        flickableDirection: Flickable.VerticalFlick
        interactive: contentHeight > height
        ScrollBar.vertical: ScrollBar { policy: ScrollBar.AsNeeded }

        Column {
          id: contentColumn
          width: panelFlick.width
          spacing: Style.space(11)

          PanelHero {
            width: parent.width
            title: strings.t("app.name")
            meta: root.heroMetaText()
            detail: strings.t("hero.nearby").arg(
              Commons.I18n.formatNumber(root.quickdrop ? root.quickdrop.onlineDeviceCount : 0)
            )
            foreground: root.foreground
            fontFamily: root.fontFamily
            iconOpacity: root.quickdrop && root.quickdrop.ready ? 1.0 : 0.48
            iconComponent: Component {
              BorderSurface {
                width: Style.space(52)
                height: Style.space(52)
                radius: Style.cornerRadius
                color: Style.selectedFillFor(root.foreground, Commons.Color.accent)
                borderSpec: Border.controlSpec("normal", root.foreground, Commons.Color.accent)

                Text {
                  anchors.centerIn: parent
                  text: "󰒗"
                  color: root.foreground
                  font.family: root.fontFamily
                  font.pixelSize: Style.space(24)
                  textFormat: Text.PlainText
                }
              }
            }
            trailingControl: Component {
              Row {
                spacing: Style.space(4)

                PanelActionButton {
                  iconText: root.quickdrop && root.quickdrop.discoverable ? "󰈈" : "󰈉"
                  tooltipText: root.quickdrop && root.quickdrop.discoverable
                    ? strings.t("action.visibility_on")
                    : strings.t("action.visibility_off")
                  foreground: root.foreground
                  fontFamily: root.fontFamily
                  enabled: !!(root.quickdrop && root.quickdrop.ready && !root.quickdrop.busy)
                  onClicked: root.quickdrop.toggleVisibility()
                }

                PanelActionButton {
                  iconText: root.quickdrop && root.quickdrop.scanning ? "󰑓" : "󰑐"
                  tooltipText: strings.t("action.scan")
                  foreground: root.foreground
                  fontFamily: root.fontFamily
                  enabled: !!(root.quickdrop && root.quickdrop.ready && !root.quickdrop.busy)
                  onClicked: root.quickdrop && root.quickdrop.scanning
                    ? root.quickdrop.stopScan()
                    : root.quickdrop.scan()
                }
              }
            }
          }

          Row {
            width: parent.width
            spacing: Style.space(6)

            ProtocolPill {
              width: (parent.width - parent.spacing) / 2
              iconText: "󰀲"
              title: strings.t("protocol.quickshare")
              statusText: root.quickdrop && root.quickdrop.protocols.quickshareScanning
                ? strings.t("protocol.scanning")
                : (root.quickdrop && root.quickdrop.protocols.quickshareReady
                  ? strings.t("protocol.ready")
                  : strings.t("protocol.unavailable"))
              active: !!(root.quickdrop && root.quickdrop.protocols.quickshareReady)
              scanning: !!(root.quickdrop && root.quickdrop.protocols.quickshareScanning)
            }

            ProtocolPill {
              width: (parent.width - parent.spacing) / 2
              iconText: "󰀵"
              title: strings.t("protocol.airdrop")
              statusText: root.quickdrop && root.quickdrop.protocols.airdropScanning
                ? strings.t("protocol.scanning")
                : (root.quickdrop && root.quickdrop.protocols.airdropReady
                  ? strings.t("protocol.ready")
                  : strings.t("protocol.unavailable"))
              active: !!(root.quickdrop && root.quickdrop.protocols.airdropReady)
              scanning: !!(root.quickdrop && root.quickdrop.protocols.airdropScanning)
              onClicked: if (root.quickdrop) root.quickdrop.checkAirdrop()
            }
          }

          BorderSurface {
            visible: !!(root.quickdrop && root.quickdrop.protocols.airdropWarning)
            width: parent.width
            implicitHeight: warnRow.implicitHeight + Style.space(12)
            color: Style.hoverFillFor(root.foreground, Commons.Color.accent)
            borderSpec: Border.flat(root.dim, 1)
            radius: Style.cornerRadius

            RowLayout {
              id: warnRow
              anchors.left: parent.left
              anchors.right: parent.right
              anchors.verticalCenter: parent.verticalCenter
              anchors.leftMargin: Style.space(9)
              anchors.rightMargin: Style.space(6)
              spacing: Style.space(8)

              Text {
                text: "󰀦"
                color: root.urgent
                font.family: root.fontFamily
                font.pixelSize: Style.font.body
                textFormat: Text.PlainText
              }

              Text {
                Layout.fillWidth: true
                text: root.quickdrop && root.quickdrop.protocols.airdropWarning
                  ? String(root.quickdrop.protocols.airdropWarning)
                  : ""
                color: root.dim
                font.family: root.fontFamily
                font.pixelSize: Style.font.caption
                wrapMode: Text.WordWrap
                textFormat: Text.PlainText
              }

              PanelActionButton {
                iconText: "󰑐"
                tooltipText: strings.t("action.retry")
                foreground: root.foreground
                fontFamily: root.fontFamily
                onClicked: if (root.quickdrop) root.quickdrop.checkAirdrop()
              }
            }
          }

          Text {
            visible: !!(root.quickdrop && (root.quickdrop.actionStatus !== "" || root.quickdrop.lastError !== ""))
            width: parent.width
            text: root.quickdrop
              ? (root.quickdrop.actionStatus !== "" ? root.quickdrop.actionStatus : root.quickdrop.lastError)
              : ""
            color: root.quickdrop && root.quickdrop.actionStatus !== "" ? root.dim : root.urgent
            font.family: root.fontFamily
            font.pixelSize: Style.font.bodySmall
            wrapMode: Text.WordWrap
            textFormat: Text.PlainText
          }

          Column {
            visible: !!(root.quickdrop && root.quickdrop.incoming !== null)
            width: parent.width
            spacing: Style.space(8)

            PanelSectionHeader {
              text: strings.t("section.incoming")
              foreground: root.urgent
              fontFamily: root.fontFamily
            }

            BorderSurface {
              width: parent.width
              implicitHeight: incomingContent.implicitHeight + Style.space(22)
              color: Style.selectedFillFor(root.urgent, root.urgent)
              borderSpec: Border.flat(root.urgent, 1)
              radius: Style.cornerRadius

              Column {
                id: incomingContent
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                anchors.leftMargin: Style.space(12)
                anchors.rightMargin: Style.space(12)
                spacing: Style.space(7)

                RowLayout {
                  width: parent.width
                  spacing: Style.space(9)

                  Text {
                    text: root.quickdrop && root.quickdrop.incoming
                      ? root.protocolGlyph(root.quickdrop.incoming.protocol)
                      : "󰇚"
                    color: root.urgent
                    font.family: root.fontFamily
                    font.pixelSize: Style.font.heading
                    textFormat: Text.PlainText
                  }

                  ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Style.space(1)

                    Text {
                      Layout.fillWidth: true
                      text: root.quickdrop && root.quickdrop.incoming
                        ? String(root.quickdrop.incoming.senderName || "Unknown device")
                        : "Unknown device"
                      color: root.foreground
                      font.family: root.fontFamily
                      font.pixelSize: Style.font.heading
                      font.bold: true
                      elide: Text.ElideRight
                      textFormat: Text.PlainText
                    }

                    Text {
                      Layout.fillWidth: true
                      text: {
                        if (!root.quickdrop || !root.quickdrop.incoming) return ""
                        var req = root.quickdrop.incoming
                        var proto = root.protocolLabel(req.protocol)
                        if (req.textPreview) return proto + "  ·  " + strings.t("incoming.clipboard")
                        var filesLabel = strings.tn("incoming.files", Number(req.fileCount || 0)).arg(
                          Commons.I18n.formatNumber(Number(req.fileCount || 0))
                        )
                        var pin = req.pinCode ? "  ·  " + strings.t("incoming.pin").arg(String(req.pinCode)) : ""
                        return proto + "  ·  " + filesLabel + "  ·  " + root.quickdrop.formatBytes(req.totalBytes) + pin
                      }
                      color: root.dim
                      font.family: root.fontFamily
                      font.pixelSize: Style.font.caption
                      elide: Text.ElideRight
                      textFormat: Text.PlainText
                    }
                  }
                }

                Row {
                  width: parent.width
                  spacing: Style.space(8)

                  DecisionButton {
                    width: (parent.width - parent.spacing) / 2
                    label: strings.t("action.decline")
                    foreground: root.urgent
                    enabled: !!(root.quickdrop && !root.quickdrop.busy)
                    onClicked: if (root.quickdrop && root.quickdrop.incoming) root.quickdrop.declineRequest(root.quickdrop.incoming.id)
                  }

                  DecisionButton {
                    width: (parent.width - parent.spacing) / 2
                    label: strings.t("action.accept")
                    foreground: root.foreground
                    filled: true
                    enabled: !!(root.quickdrop && !root.quickdrop.busy)
                    onClicked: if (root.quickdrop && root.quickdrop.incoming) root.quickdrop.acceptRequest(root.quickdrop.incoming.id)
                  }
                }
              }
            }
          }

          PanelSeparator {
            foreground: root.foreground
          }

          Column {
            width: parent.width
            spacing: Style.space(8)

            PanelSectionHeader {
              text: strings.t("section.send")
              foreground: root.foreground
              fontFamily: root.fontFamily
            }

            Row {
              width: parent.width
              spacing: Style.space(8)

              ActionTile {
                width: (parent.width - parent.spacing) / 2
                iconText: "󰒊"
                label: strings.t("action.send_files")
                enabled: !!(root.quickdrop && root.quickdrop.ready && !root.quickdrop.choosing)
                selected: !!(root.payloadReady && String(root.quickdrop.payloadLabel).indexOf("Folder:") !== 0)
                onClicked: root.closeForChooser("files", "")
              }

              ActionTile {
                width: (parent.width - parent.spacing) / 2
                iconText: "󰉋"
                label: strings.t("action.send_folder")
                enabled: !!(root.quickdrop && root.quickdrop.ready && !root.quickdrop.choosing)
                selected: !!(root.payloadReady && String(root.quickdrop.payloadLabel).indexOf("Folder:") === 0)
                onClicked: root.closeForChooser("folder", "")
              }
            }

            BorderSurface {
              visible: root.payloadReady
              width: parent.width
              implicitHeight: payloadRow.implicitHeight + Style.space(14)
              color: Style.selectedFillFor(root.foreground, Commons.Color.accent)
              borderSpec: Border.controlSpec("normal", root.foreground, Commons.Color.accent)
              radius: Style.cornerRadius

              RowLayout {
                id: payloadRow
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                anchors.leftMargin: Style.space(10)
                anchors.rightMargin: Style.space(7)
                spacing: Style.space(8)

                Text {
                  text: "󰒊"
                  color: root.foreground
                  font.family: root.fontFamily
                  font.pixelSize: Style.font.body
                  textFormat: Text.PlainText
                }

                BorderSurface {
                  visible: !!(root.quickdrop && root.quickdrop.payloadSource === "flea")
                  implicitWidth: fleaBadgeText.implicitWidth + Style.space(10)
                  implicitHeight: Style.space(18)
                  radius: Style.cornerRadius
                  color: Style.selectedFillFor(root.foreground, Commons.Color.accent)
                  borderSpec: Border.controlSpec("normal", root.foreground, Commons.Color.accent)

                  Text {
                    id: fleaBadgeText
                    anchors.centerIn: parent
                    text: strings.t("payload.from_flea")
                    color: root.foreground
                    font.family: root.fontFamily
                    font.pixelSize: Style.font.caption
                    font.bold: true
                    textFormat: Text.PlainText
                  }
                }

                Text {
                  Layout.fillWidth: true
                  text: root.quickdrop ? root.quickdrop.payloadLabel : ""
                  color: root.foreground
                  font.family: root.fontFamily
                  font.pixelSize: Style.font.body
                  font.bold: true
                  elide: Text.ElideMiddle
                  textFormat: Text.PlainText
                }

                PanelActionButton {
                  iconText: "󰅖"
                  tooltipText: strings.t("action.clear")
                  foreground: root.foreground
                  fontFamily: root.fontFamily
                  onClicked: root.quickdrop.clearPayload()
                }
              }
            }

            Text {
              width: parent.width
              text: root.payloadReady ? strings.t("hint.pick_device") : strings.t("hint.pick_files")
              color: root.dim
              font.family: root.fontFamily
              font.pixelSize: Style.font.caption
              horizontalAlignment: Text.AlignHCenter
              textFormat: Text.PlainText
            }
          }

          PanelSeparator {
            foreground: root.foreground
          }

          Column {
            width: parent.width
            spacing: Style.space(8)

            RowLayout {
              width: parent.width
              spacing: Style.space(6)

              PanelSectionHeader {
                Layout.fillWidth: true
                text: strings.t("section.devices")
                foreground: root.foreground
                fontFamily: root.fontFamily
              }

              Row {
                spacing: Style.space(4)

                FilterChip {
                  label: strings.t("filter.all")
                  active: root.protocolFilter === "all"
                  onClicked: root.protocolFilter = "all"
                }

                FilterChip {
                  label: strings.t("filter.quickshare")
                  active: root.protocolFilter === "quickshare"
                  onClicked: root.protocolFilter = "quickshare"
                }

                FilterChip {
                  label: strings.t("filter.airdrop")
                  active: root.protocolFilter === "airdrop"
                  onClicked: root.protocolFilter = "airdrop"
                }
              }
            }

            Text {
              visible: root.nearbyDevices.length === 0
              width: parent.width
              text: root.quickdrop && root.quickdrop.scanning
                ? strings.t("devices.scanning")
                : strings.t("devices.empty")
              color: root.dim
              font.family: root.fontFamily
              font.pixelSize: Style.font.body
              horizontalAlignment: Text.AlignHCenter
              wrapMode: Text.WordWrap
              textFormat: Text.PlainText
            }

            Column {
              width: parent.width
              spacing: Style.space(5)

              Repeater {
                model: root.nearbyDevices

                DeviceRow {
                  required property var modelData
                  width: parent.width
                  device: modelData
                }
              }
            }
          }

          PanelSeparator {
            visible: root.visibleTransfers.length > 0
            foreground: root.foreground
          }

          Column {
            visible: root.visibleTransfers.length > 0
            width: parent.width
            spacing: Style.space(8)

            PanelSectionHeader {
              text: strings.t("section.activity")
              foreground: root.foreground
              fontFamily: root.fontFamily
            }

            Column {
              width: parent.width
              spacing: Style.space(6)

              Repeater {
                model: root.visibleTransfers

                TransferRow {
                  required property var modelData
                  width: parent.width
                  transfer: modelData
                }
              }
            }
          }

          Text {
            visible: !!(root.quickdrop && root.quickdrop.daemon.destination)
            width: parent.width
            text: visible
              ? strings.t("footer.destination").arg(String(root.quickdrop.daemon.destination))
              : ""
            color: Qt.darker(root.dim, 1.18)
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
            horizontalAlignment: Text.AlignHCenter
            elide: Text.ElideMiddle
            textFormat: Text.PlainText
          }
        }
      }
    }
  }

  component ProtocolPill: CursorSurface {
    id: pill

    property string iconText: ""
    property string title: ""
    property string statusText: ""
    property bool active: false
    property bool scanning: false
    signal clicked()

    foreground: root.foreground
    current: active
    fill: Style.hoverFillFor(root.foreground, Commons.Color.accent)
    currentFill: Style.selectedFillFor(root.foreground, Commons.Color.accent)
    implicitHeight: Style.space(34)

    RowLayout {
      anchors.fill: parent
      anchors.leftMargin: Style.space(9)
      anchors.rightMargin: Style.space(9)
      spacing: Style.space(6)

      Text {
        text: pill.iconText
        color: pill.active ? root.foreground : root.dim
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
        textFormat: Text.PlainText
      }

      Text {
        Layout.fillWidth: true
        text: pill.title
        color: pill.active ? root.foreground : root.dim
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
        font.bold: true
        elide: Text.ElideRight
        textFormat: Text.PlainText
      }

      Text {
        text: pill.statusText
        color: pill.scanning ? Commons.Color.accent : (pill.active ? root.foreground : root.dim)
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
        textFormat: Text.PlainText
      }
    }

    MouseArea {
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      onClicked: pill.clicked()
    }
  }

  component FilterChip: BorderSurface {
    id: chip

    property string label: ""
    property bool active: false
    signal clicked()

    implicitWidth: chipText.implicitWidth + Style.space(12)
    implicitHeight: Style.space(22)
    radius: Style.cornerRadius
    color: active ? Style.selectedFillFor(root.foreground, Commons.Color.accent) : "transparent"
    borderSpec: active ? Border.controlSpec("normal", root.foreground, Commons.Color.accent) : Border.flat(root.dim, 1)

    Text {
      id: chipText
      anchors.centerIn: parent
      text: chip.label
      color: chip.active ? root.foreground : root.dim
      font.family: root.fontFamily
      font.pixelSize: Style.font.caption
      font.bold: chip.active
      textFormat: Text.PlainText
    }

    MouseArea {
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      onClicked: chip.clicked()
    }
  }

  component ActionTile: CursorSurface {
    id: tile

    property string iconText: ""
    property string label: ""
    property bool selected: false
    signal clicked()

    foreground: root.foreground
    current: selected
    fill: Style.hoverFillFor(root.foreground, Commons.Color.accent)
    currentFill: Style.selectedFillFor(root.foreground, Commons.Color.accent)
    implicitHeight: Style.space(58)

    Row {
      anchors.centerIn: parent
      spacing: Style.space(8)

      Text {
        anchors.verticalCenter: parent.verticalCenter
        text: tile.iconText
        color: tile.enabled ? root.foreground : root.dim
        font.family: root.fontFamily
        font.pixelSize: Style.font.heading
        textFormat: Text.PlainText
      }

      Text {
        anchors.verticalCenter: parent.verticalCenter
        text: tile.label
        color: tile.enabled ? root.foreground : root.dim
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
        font.bold: true
        textFormat: Text.PlainText
      }
    }

    MouseArea {
      anchors.fill: parent
      hoverEnabled: true
      enabled: tile.enabled
      cursorShape: tile.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
      onClicked: tile.clicked()
    }
  }

  component DecisionButton: BorderSurface {
    id: decision

    property string label: ""
    property color foreground: root.foreground
    property bool filled: false
    signal clicked()

    implicitHeight: Style.space(34)
    color: filled
      ? (mouse.containsMouse ? Style.focusFillFor(foreground, Commons.Color.accent) : Style.selectedFillFor(foreground, Commons.Color.accent))
      : (mouse.containsMouse ? Style.hoverFillFor(foreground, Commons.Color.accent) : "transparent")
    borderSpec: Border.controlSpec(mouse.containsMouse ? "hover-cursor" : "normal", foreground, Commons.Color.accent)
    radius: Style.cornerRadius
    opacity: enabled ? 1.0 : 0.45

    Text {
      anchors.centerIn: parent
      text: decision.label
      color: decision.foreground
      font.family: root.fontFamily
      font.pixelSize: Style.font.body
      font.bold: true
      textFormat: Text.PlainText
    }

    MouseArea {
      id: mouse
      anchors.fill: parent
      hoverEnabled: true
      enabled: decision.enabled
      cursorShape: decision.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
      onClicked: decision.clicked()
    }
  }

  component DeviceRow: CursorSurface {
    id: deviceRow

    property var device: null
    readonly property string devName: device ? String(device.name || "Unknown device") : "Unknown device"
    readonly property string proto: device ? String(device.protocol || "quickshare") : "quickshare"
    readonly property string subtitle: {
      if (!device) return ""
      var parts = [root.protocolLabel(proto)]
      if (device.transport) parts.push(String(device.transport))
      return parts.join("  ·  ")
    }

    foreground: root.foreground
    fill: Style.hoverFillFor(root.foreground, Commons.Color.accent)
    implicitHeight: Style.space(54)

    RowLayout {
      anchors.fill: parent
      anchors.leftMargin: Style.space(10)
      anchors.rightMargin: Style.space(8)
      spacing: Style.space(9)

      Text {
        text: root.deviceGlyph(deviceRow.device ? deviceRow.device.deviceType : "")
        color: root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.heading
        textFormat: Text.PlainText
      }

      ColumnLayout {
        Layout.fillWidth: true
        spacing: Style.space(1)

        Text {
          Layout.fillWidth: true
          text: deviceRow.devName
          color: root.foreground
          font.family: root.fontFamily
          font.pixelSize: Style.font.body
          font.bold: true
          elide: Text.ElideRight
          textFormat: Text.PlainText
        }

        Row {
          spacing: Style.space(4)

          Text {
            text: root.protocolGlyph(deviceRow.proto)
            color: root.dim
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
            textFormat: Text.PlainText
          }

          Text {
            text: deviceRow.subtitle
            color: root.dim
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
            textFormat: Text.PlainText
          }
        }
      }

      BorderSurface {
        implicitWidth: sendLabel.implicitWidth + Style.space(16)
        implicitHeight: Style.space(28)
        color: root.payloadReady ? Style.selectedFillFor(root.foreground, Commons.Color.accent) : "transparent"
        borderSpec: root.payloadReady
          ? Border.controlSpec("normal", root.foreground, Commons.Color.accent)
          : Border.flat(root.dim, 1)
        radius: Style.cornerRadius

        Text {
          id: sendLabel
          anchors.centerIn: parent
          text: root.payloadReady ? strings.t("devices.send_now") : strings.t("devices.pick_send")
          color: root.payloadReady ? root.foreground : root.dim
          font.family: root.fontFamily
          font.pixelSize: Style.font.caption
          font.bold: true
          font.letterSpacing: 0.8
          textFormat: Text.PlainText
        }
      }
    }

    MouseArea {
      anchors.fill: parent
      hoverEnabled: true
      enabled: !!(root.quickdrop && !root.quickdrop.busy && deviceRow.device)
      cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
      onClicked: {
        if (!deviceRow.device || !root.quickdrop) return
        if (root.payloadReady) root.quickdrop.sendToDevice(deviceRow.device.id)
        else root.closeForChooser("files", deviceRow.device.id)
      }
    }
  }

  component TransferRow: CursorSurface {
    id: transferRow

    property var transfer: null
    readonly property bool active: root.isTransferActive(transfer)
    readonly property real progress: root.transferProgress(transfer)
    readonly property bool failed: transfer && String(transfer.state || "") === "failed"

    foreground: root.foreground
    implicitHeight: transferBody.implicitHeight + Style.space(16)

    Column {
      id: transferBody
      anchors.left: parent.left
      anchors.right: parent.right
      anchors.verticalCenter: parent.verticalCenter
      anchors.leftMargin: Style.space(10)
      anchors.rightMargin: Style.space(8)
      spacing: Style.space(5)

      RowLayout {
        width: parent.width
        spacing: Style.space(8)

        Text {
          text: transfer && String(transfer.direction || "") === "incoming" ? "󰁅" : "󰁝"
          color: transferRow.failed ? root.urgent : (transferRow.active ? root.foreground : root.dim)
          font.family: root.fontFamily
          font.pixelSize: Style.font.body
          textFormat: Text.PlainText
        }

        ColumnLayout {
          Layout.fillWidth: true
          spacing: Style.space(1)

          Text {
            Layout.fillWidth: true
            text: transfer ? String(transfer.title || "Transfer") : "Transfer"
            color: root.foreground
            font.family: root.fontFamily
            font.pixelSize: Style.font.body
            elide: Text.ElideMiddle
            textFormat: Text.PlainText
          }

          Text {
            Layout.fillWidth: true
            text: root.transferMeta(transferRow.transfer)
            color: root.dim
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
            elide: Text.ElideRight
            textFormat: Text.PlainText
          }
        }

        Text {
          text: root.stateLabel(transfer ? transfer.state : "")
          color: transferRow.failed ? root.urgent : (transferRow.active ? root.foreground : root.dim)
          font.family: root.fontFamily
          font.pixelSize: Style.font.caption
          font.bold: true
          font.letterSpacing: 0.6
          textFormat: Text.PlainText
        }

        PanelActionButton {
          visible: transferRow.active
          iconText: "󰜺"
          tooltipText: strings.t("action.cancel")
          foreground: root.foreground
          hoverColor: root.urgent
          fontFamily: root.fontFamily
          enabled: !!(root.quickdrop && !root.quickdrop.busy && transfer)
          onClicked: if (transferRow.transfer) root.quickdrop.cancelTransfer(transferRow.transfer.id)
        }
      }

      Rectangle {
        visible: transferRow.active || transferRow.progress > 0
        width: parent.width
        height: Style.space(3)
        radius: height / 2
        color: Qt.darker(root.foreground, 2.2)

        Rectangle {
          width: parent.width * transferRow.progress
          height: parent.height
          radius: parent.radius
          color: transferRow.failed ? root.urgent : root.foreground
          Behavior on width { NumberAnimation { duration: Style.duration(140); easing.type: Easing.OutQuad } }
        }
      }
    }
  }
}
