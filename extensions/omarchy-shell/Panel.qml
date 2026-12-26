import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Quickshell
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import qs.Ui as Ui
import "Model.js" as Model

Panel {
  id: root
  moduleName: "io.github.nikitakurganovich.operettui"
  ipcTarget: "io.github.nikitakurganovich.operettui"
  manageIpc: false
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  Commons.Translations {
    id: strings
    directory: Qt.resolvedUrl("i18n")
  }

  Service {
    id: vpn
    settings: root.settings
    panelOpen: root.opened
    staleSelectionMessage: strings.t("panel.staleSelection")
  }

  // Cursor state: "header" (0=refresh, 1=openTui) | "sessions" | "profiles"
  property string focusSection: "header"
  property int headerIndex: 1
  property int sessionIndex: 0
  property int profileIndex: 0
  property bool cursorActive: false
  property bool importFormOpen: false
  property bool importPersistent: true
  property string importFormError: ""
  property var pendingRemoveProfile: null

  readonly property color foreground: bar ? bar.foreground : Commons.Color.foreground
  readonly property color surface: bar ? bar.background : Commons.Color.background
  readonly property color urgent: bar ? bar.urgent : Commons.Color.urgent
  readonly property color accent: Commons.Color.accent
  readonly property color dim: Qt.darker(foreground, 1.55)
  readonly property string fontFamily: bar ? bar.fontFamily : Style.font.family
  readonly property bool showProfileName: setting("showProfileName", false) === true
  readonly property color barIconColor: vpn.active
    ? barForeground
    : (vpn.pausedOnly ? accent : Qt.darker(barForeground, 1.55))
  readonly property color hoverFill: bar ? Style.hoverFillFor(bar.foreground, accent) : "transparent"
  readonly property color selectedFill: bar ? Style.selectedFillFor(bar.foreground, accent) : "transparent"

  readonly property string heroMeta: {
    if (!vpn.installed) return strings.t("bar.notInstalled")
    if (!vpn.sessionsAvailable && !vpn.busy) return strings.t("panel.statusUnavailable")
    if (vpn.connectedCount > 0) {
      var first = vpn.sessions[0]
      var dev = first && first.device ? " · " + first.device : ""
      return strings.t("panel.connected") + dev
    }
    if (vpn.pausedCount > 0) return strings.t("panel.paused")
    if (vpn.sessions.length > 0) return String(vpn.sessions[0].statusKind || strings.t("panel.connecting"))
    return strings.t("panel.disconnected")
  }

  readonly property string heroTitle: {
    if (vpn.sessions.length > 0) return String(vpn.sessions[0].configName || strings.t("panel.title"))
    return strings.t("panel.title")
  }

  readonly property string barTooltipText: Model.summarizeTooltip({
    installed: vpn.installed,
    sessions: vpn.sessions,
    stats: vpn.stats,
    lastError: vpn.lastError
  }, {
    notInstalled: strings.t("bar.notInstalled"),
    disconnected: strings.t("bar.disconnected"),
    errorPrefix: strings.t("bar.errorPrefix"),
    shortcutHint: strings.t("bar.shortcutHint")
  })

  function ensureCursor() {
    if (vpn.sessions.length > 0) {
      sessionIndex = Math.max(0, Math.min(sessionIndex, vpn.sessions.length - 1))
    } else {
      sessionIndex = 0
      if (focusSection === "sessions") {
        focusSection = vpn.configs.length > 0 ? "profiles" : "header"
      }
    }

    if (vpn.configs.length > 0) {
      profileIndex = Math.max(0, Math.min(profileIndex, vpn.configs.length - 1))
    } else {
      profileIndex = 0
      if (focusSection === "profiles") {
        focusSection = vpn.sessions.length > 0 ? "sessions" : "header"
      }
    }
  }

  function selectedSession() {
    if (vpn.sessions.length === 0) return null
    var idx = Math.max(0, Math.min(sessionIndex, vpn.sessions.length - 1))
    return vpn.sessions[idx]
  }

  function selectedProfile() {
    if (vpn.configs.length === 0) return null
    var idx = Math.max(0, Math.min(profileIndex, vpn.configs.length - 1))
    return vpn.configs[idx]
  }

  function isProfileActive(profile) {
    if (!profile) return false
    for (var i = 0; i < vpn.sessions.length; i++) {
      if (vpn.sessions[i].configName === profile.name) return true
    }
    return false
  }

  function moveCursor(dx, dy) {
    ensureCursor()
    if (dx !== 0 && focusSection === "header") {
      headerIndex = Math.max(0, Math.min(1, headerIndex + dx))
      return
    }

    if (dy > 0) {
      if (focusSection === "header") {
        if (vpn.sessions.length > 0) { focusSection = "sessions"; sessionIndex = 0 }
        else if (vpn.configs.length > 0) { focusSection = "profiles"; profileIndex = 0 }
      } else if (focusSection === "sessions") {
        if (sessionIndex + 1 < vpn.sessions.length) sessionIndex += 1
        else if (vpn.configs.length > 0) { focusSection = "profiles"; profileIndex = 0 }
      } else if (focusSection === "profiles") {
        if (profileIndex + 1 < vpn.configs.length) profileIndex += 1
      }
    } else if (dy < 0) {
      if (focusSection === "profiles") {
        if (profileIndex > 0) profileIndex -= 1
        else if (vpn.sessions.length > 0) { focusSection = "sessions"; sessionIndex = vpn.sessions.length - 1 }
        else focusSection = "header"
      } else if (focusSection === "sessions") {
        if (sessionIndex > 0) sessionIndex -= 1
        else focusSection = "header"
      }
    }
  }

  function activateCursor() {
    if (focusSection === "header") {
      if (headerIndex === 0) vpn.refresh(true)
      else {
        root.close()
        vpn.openTui()
      }
      return
    }
    if (focusSection === "sessions") {
      var ses = selectedSession()
      if (ses && vpn.capabilities.pauseResume) {
        vpn.toggleSessionPause(
          ses,
          strings.t("panel.pausingAction").arg(ses.configName),
          strings.t("panel.resumingAction").arg(ses.configName)
        )
      }
      return
    }
    if (focusSection === "profiles") {
      var cfg = selectedProfile()
      if (cfg && cfg.valid) {
        vpn.connectProfile(cfg.path, strings.t("panel.connectingAction").arg(cfg.name), cfg.selectionIdentity || vpn.selectionIdentity)
      }
    }
  }

  function triggerQuickToggle() {
    return vpn.quickToggle({
      connecting: strings.t("panel.connectingAction").arg(vpn.primaryProfileName || "VPN"),
      disconnecting: strings.t("panel.disconnectingAction").arg(vpn.primaryProfileName || "VPN"),
      resuming: strings.t("panel.resumingAction").arg(vpn.primaryProfileName || "VPN")
    })
  }

  function openImportForm() {
    importFormOpen = true
    importPersistent = true
    importFormError = ""
    if (panel.loadedContent && panel.loadedContent.importPathField) {
      panel.loadedContent.importPathField.text = ""
    }
    if (panel.loadedContent && panel.loadedContent.importNameField) {
      panel.loadedContent.importNameField.text = ""
    }
    Qt.callLater(function() {
      if (panel.loadedContent && panel.loadedContent.importPathField) {
        panel.loadedContent.importPathField.forceActiveFocus()
      }
    })
  }

  function closeImportForm() {
    importFormOpen = false
    importFormError = ""
    if (panel.loadedContent) {
      panel.loadedContent.forceActiveFocus()
    }
  }

  function startImportFlow() {
    if (!vpn.configsAvailable || !vpn.capabilities.importConfig || vpn.busy || vpn.pickerRunning) return
    if (importFormOpen) {
      closeImportForm()
      return
    }
    vpn.pickConfigFile(
      strings.t("panel.importPickerTitle"),
      strings.t("panel.importPickerFilter")
    )
  }

  function submitImportForm() {
    if (!panel.loadedContent) return
    var pathVal = panel.loadedContent.importPathField ? panel.loadedContent.importPathField.text : ""
    var nameVal = panel.loadedContent.importNameField ? panel.loadedContent.importNameField.text : ""
    var validated = Model.validateImportInput(pathVal, nameVal)
    if (!validated.ok) {
      importFormError = validated.error
      return
    }
    var effectiveName = validated.name || Model.deriveProfileName(validated.filePath)
    var displayName = effectiveName || validated.filePath
    var ok = vpn.importConfig(
      validated.filePath,
      effectiveName,
      importPersistent,
      strings.t("panel.importingAction").arg(displayName),
      vpn.selectionIdentity
    )
    if (ok) {
      closeImportForm()
    }
  }

  onOpenedChanged: {
    if (opened) {
      cursorActive = false
      ensureCursor()
    } else {
      importFormOpen = false
      importFormError = ""
      pendingRemoveProfile = null
    }
  }

  Connections {
    target: vpn
    function onSessionsChanged() { root.ensureCursor() }
    function onConfigsChanged() { root.ensureCursor() }
    function onSelectionChanged() {
      root.pendingRemoveProfile = null
      root.importFormOpen = false
      root.importFormError = ""
      root.cursorActive = false
      root.ensureCursor()
    }
    function onFilePicked(filePath) {
      var derived = Model.deriveProfileName(filePath)
      vpn.importConfig(
        filePath,
        derived,
        true,
        strings.t("panel.importingAction").arg(derived || filePath),
        vpn.selectionIdentity
      )
    }
    function onFilePickerUnavailable() {
      root.openImportForm()
    }
  }

  ShellIpc {
    target: root.ipcTarget
    function open(): void { root.open() }
    function close(): void { root.close() }
    function show(): void { root.open() }
    function hide(): void { root.close() }
    function toggle(): void { root.toggle() }
    function refresh(): string { vpn.refresh(true); return "ok" }
    function quickToggle(): string { return root.triggerQuickToggle() ? "ok" : "noop" }
    function openTui(): string { vpn.openTui(); return "ok" }
    function status(): string { return vpn.statusText }
  }

  TextMetrics {
    id: barLabelMetrics
    font.family: root.fontFamily
    font.pixelSize: Style.bar.iconFont
    text: button.labelText
  }

  BarIconButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    labelText: !(root.bar && root.bar.vertical) && root.showProfileName && vpn.primaryProfileName !== ""
      ? Model.clampString(vpn.primaryProfileName, 18)
      : ""
    slotSize: labelText !== ""
      ? Math.max(Style.bar.iconSlot, Math.ceil(barLabelMetrics.advanceWidth) + Style.bar.iconCanvas + Style.space(12))
      : Style.bar.iconSlot
    active: vpn.hasError
    useActiveColor: vpn.hasError
    activeColor: root.urgent
    tooltipText: root.barTooltipText
    iconComponent: Component {
      Item {
        VpnIcon {
          x: (parent.width - width) / 2
          y: (parent.height - height) / 2
          iconSize: button.iconSize
          color: root.barIconColor
          badgeColor: root.urgent
          connected: vpn.active
          paused: vpn.pausedOnly
          crossed: vpn.installed && !vpn.active && !vpn.pausedOnly && vpn.sessions.length === 0
          warning: !vpn.installed || vpn.lastError !== ""
        }
      }
    }
    onPressed: function(buttonCode) {
      if (buttonCode === Qt.RightButton) root.triggerQuickToggle()
      else if (buttonCode === Qt.MiddleButton) vpn.refresh(true)
      else root.toggle()
    }
  }

  KeyboardPanel {
    id: panel
    anchorItem: button
    owner: root
    bar: root.bar
    open: root.opened
    yielding: vpn.pickerRunning
    focusTarget: panel.loadedContent
    contentWidth: panel.fittedContentWidth(Style.space(380))
    contentHeight: panel.fittedContentHeight(panel.loadedContentHeight, Style.space(520))

    content: PanelKeyCatcher {
      id: keyCatcher
      property alias importPathField: importPathField
      property alias importNameField: importNameField
      implicitHeight: column.implicitHeight
      anchors.fill: parent
      blocked: removeConfirm.opened || importPathField.activeFocus || importNameField.activeFocus

      onMoveRequested: function(dx, dy) {
        if (!root.cursorActive) {
          root.cursorActive = true
          root.ensureCursor()
          return
        }
        root.moveCursor(dx, dy)
      }
      onActivateRequested: {
        if (root.cursorActive) root.activateCursor()
      }
      onCloseRequested: {
        if (root.importFormOpen) root.closeImportForm()
        else root.close()
      }
      onTabRequested: function(direction) { root.switchPanel(direction) }
      onDeleteRequested: {
        if (root.focusSection === "profiles") {
          var cfg = root.selectedProfile()
          if (cfg && !root.isProfileActive(cfg) && vpn.configsAvailable && vpn.sessionsAvailable
              && vpn.capabilities.removeConfig && !vpn.busy) {
            root.pendingRemoveProfile = Model.openRemoveConfirm({ selectionIdentity: vpn.selectionIdentity }, cfg)
          }
          return
        }
        var ses = root.selectedSession()
        if (ses) {
          vpn.disconnectSession(
            ses.path,
            strings.t("panel.disconnectingAction").arg(ses.configName),
            ses.selectionIdentity || vpn.selectionIdentity
          )
        }
      }
      onTextKey: function(t) {
        if (t === "r") {
          vpn.refresh(true)
        } else if (t === "a" || t === "A") {
          root.startImportFlow()
        } else if (t === "R") {
          var rs = root.selectedSession()
          if (rs && vpn.capabilities.restart) {
            vpn.restartSession(
              rs.path,
              strings.t("panel.restartingAction").arg(rs.configName),
              rs.selectionIdentity || vpn.selectionIdentity
            )
          }
        } else if (t === "p" || t === "P") {
          var ps = root.selectedSession()
          if (ps && vpn.capabilities.pauseResume) {
            vpn.toggleSessionPause(
              ps,
              strings.t("panel.pausingAction").arg(ps.configName),
              strings.t("panel.resumingAction").arg(ps.configName)
            )
          }
        } else if (t === "d") {
          var ds = root.selectedSession()
          if (ds) {
            vpn.disconnectSession(
              ds.path,
              strings.t("panel.disconnectingAction").arg(ds.configName),
              ds.selectionIdentity || vpn.selectionIdentity
            )
          }
        } else if (t === "o" || t === "O") {
          root.close()
          vpn.openTui()
        }
      }

      Flickable {
        id: panelFlick
        anchors.fill: parent
        contentWidth: width
        contentHeight: column.implicitHeight
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        flickableDirection: Flickable.VerticalFlick
        interactive: contentHeight > height
        ScrollBar.vertical: ScrollBar { policy: ScrollBar.AsNeeded }

        Column {
          id: column
          width: panelFlick.width
          spacing: Style.space(12)

          Item {
            id: header
            width: parent.width
            implicitHeight: hero.implicitHeight
            readonly property bool refreshCursor: root.cursorActive && root.focusSection === "header" && root.headerIndex === 0
            readonly property bool openTuiCursor: root.cursorActive && root.focusSection === "header" && root.headerIndex === 1
            function focusHeader(idx) {
              root.cursorActive = true
              root.focusSection = "header"
              root.headerIndex = idx
            }

            PanelHero {
              id: hero
              width: parent.width
              title: root.heroTitle
              meta: root.heroMeta
              detail: vpn.backend !== "" ? vpn.backend : ""
              foreground: root.foreground
              fontFamily: root.fontFamily
              iconOpacity: vpn.active || vpn.pausedOnly ? 1.0 : 0.6
              iconComponent: Component {
                VpnIcon {
                  iconSize: Style.font.display
                  color: vpn.active ? root.foreground : (vpn.pausedOnly ? root.accent : root.dim)
                  badgeColor: root.urgent
                  connected: vpn.active
                  paused: vpn.pausedOnly
                  crossed: vpn.installed && !vpn.active && !vpn.pausedOnly && vpn.sessions.length === 0
                  warning: !vpn.installed || vpn.lastError !== ""
                }
              }

              trailingControl: Component {
                Row {
                  spacing: Style.space(4)

                  PanelActionButton {
                    iconText: "󰑐"
                    tooltipText: strings.t("panel.refreshTooltip")
                    foreground: hero.foreground
                    fontFamily: hero.fontFamily
                    bordered: true
                    enabled: !vpn.refreshing
                    hasCursor: header.refreshCursor
                    onHovered: function(on) { if (on) header.focusHeader(0) }
                    onClicked: vpn.refresh(true)
                  }

                  PanelActionButton {
                    iconText: ""
                    tooltipText: strings.t("panel.openTuiTooltip")
                    foreground: hero.foreground
                    fontFamily: hero.fontFamily
                    bordered: true
                    hasCursor: header.openTuiCursor
                    onHovered: function(on) { if (on) header.focusHeader(1) }
                    onClicked: {
                      root.close()
                      vpn.openTui()
                    }
                  }
                }
              }
            }
          }

          PlainText {
            visible: vpn.actionStatus !== "" || vpn.lastError !== ""
            width: parent.width
            text: vpn.actionStatus !== "" ? vpn.actionStatus : vpn.lastError
            color: vpn.lastError !== "" && vpn.actionStatus === "" ? root.urgent : root.dim
            font.family: root.fontFamily
            font.pixelSize: Style.font.bodySmall
            wrapMode: Text.WordWrap
          }

          BorderSurface {
            visible: !vpn.installed
            width: parent.width
            implicitHeight: missingText.implicitHeight + Style.space(16)
            color: "transparent"
            borderSpec: Border.controlSpec("normal", root.foreground, root.urgent)
            radius: Style.cornerRadius

            PlainText {
              id: missingText
              anchors.left: parent.left
              anchors.right: parent.right
              anchors.verticalCenter: parent.verticalCenter
              anchors.margins: Style.space(10)
              text: strings.t("panel.missingBinary").arg(vpn.resolvedBin)
              color: root.dim
              font.family: root.fontFamily
              font.pixelSize: Style.font.bodySmall
              wrapMode: Text.WordWrap
            }
          }

          PanelSeparator {
            visible: vpn.installed
            foreground: root.foreground
          }

          Column {
            visible: vpn.installed
            width: parent.width
            spacing: Style.space(8)

            PanelSectionHeader {
              text: strings.tn("panel.sessionsHeader", vpn.sessions.length).arg(Commons.I18n.formatNumber(vpn.sessions.length))
              foreground: root.foreground
              fontFamily: root.fontFamily
            }

            PlainText {
              visible: vpn.sessions.length === 0
              width: parent.width
              text: strings.t("panel.noSessions")
              color: root.dim
              font.family: root.fontFamily
              font.pixelSize: Style.font.bodySmall
              wrapMode: Text.WordWrap
            }

            Repeater {
              model: vpn.sessions
              SessionRow {
                required property var modelData
                required property int index
                width: parent.width
                session: modelData
                rowIndex: index
              }
            }
          }

          PanelSeparator {
            visible: vpn.installed || root.importFormOpen
            foreground: root.foreground
          }

          Column {
            visible: vpn.installed || root.importFormOpen
            width: parent.width
            spacing: Style.space(8)

            RowLayout {
              visible: vpn.installed
              width: parent.width
              spacing: Style.space(6)

              PanelSectionHeader {
                Layout.fillWidth: true
                text: strings.tn("panel.profilesHeader", vpn.configs.length).arg(Commons.I18n.formatNumber(vpn.configs.length))
                foreground: root.foreground
                fontFamily: root.fontFamily
              }

              PanelActionButton {
                visible: vpn.capabilities.importConfig
                iconText: "+"
                tooltipText: strings.t("panel.importTooltip")
                foreground: root.foreground
                fontFamily: root.fontFamily
                bordered: true
                enabled: vpn.configsAvailable && !vpn.busy && !vpn.pickerRunning
                onClicked: root.startImportFlow()
              }
            }

            BorderSurface {
              id: importForm
              visible: root.importFormOpen
              width: parent.width
              implicitHeight: importFormCol.implicitHeight + Style.space(18)
              color: "transparent"
              borderSpec: Border.controlSpec("normal", root.foreground, root.accent)
              radius: Style.cornerRadius

              ColumnLayout {
                id: importFormCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: Style.space(9)
                spacing: Style.space(8)

                PlainText {
                  Layout.fillWidth: true
                  text: strings.t("panel.importFormTitle")
                  color: root.foreground
                  font.family: root.fontFamily
                  font.pixelSize: Style.font.bodySmall
                  font.bold: true
                }

                Ui.TextField {
                  id: importPathField
                  Layout.fillWidth: true
                  foreground: root.foreground
                  accent: root.accent
                  font.family: root.fontFamily
                  placeholderText: strings.t("panel.importPathPlaceholder")
                  onTextChanged: if (root.importFormError !== "") root.importFormError = ""
                  onAccepted: importNameField.forceActiveFocus()
                  Keys.onEscapePressed: root.closeImportForm()
                }

                Ui.TextField {
                  id: importNameField
                  Layout.fillWidth: true
                  foreground: root.foreground
                  accent: root.accent
                  font.family: root.fontFamily
                  placeholderText: {
                    var derived = Model.deriveProfileName(importPathField.text)
                    return derived !== ""
                      ? strings.t("panel.importNameDefault").arg(derived)
                      : strings.t("panel.importNamePlaceholder")
                  }
                  onTextChanged: if (root.importFormError !== "") root.importFormError = ""
                  onAccepted: root.submitImportForm()
                  Keys.onEscapePressed: root.closeImportForm()
                }

                RowLayout {
                  Layout.fillWidth: true
                  spacing: Style.space(8)

                  PlainText {
                    Layout.fillWidth: true
                    text: strings.t("panel.importPersistentLabel")
                    color: root.dim
                    font.family: root.fontFamily
                    font.pixelSize: Style.font.bodySmall
                  }

                  Ui.ToggleSwitch {
                    checked: root.importPersistent
                    foreground: root.foreground
                    accent: root.accent
                    onToggled: root.importPersistent = !root.importPersistent
                  }
                }

                PlainText {
                  visible: root.importFormError !== ""
                  Layout.fillWidth: true
                  text: root.importFormError
                  color: root.urgent
                  font.family: root.fontFamily
                  font.pixelSize: Style.font.caption
                  wrapMode: Text.WordWrap
                }

                RowLayout {
                  Layout.fillWidth: true
                  spacing: Style.space(8)

                  Item { Layout.fillWidth: true }

                  Ui.Button {
                    text: strings.t("panel.cancel")
                    foreground: root.foreground
                    accent: root.accent
                    fontFamily: root.fontFamily
                    bordered: true
                    focusable: true
                    onClicked: root.closeImportForm()
                  }

                  Ui.Button {
                    text: strings.t("panel.importSubmit")
                    foreground: root.foreground
                    accent: root.accent
                    fontFamily: root.fontFamily
                    bordered: true
                    selected: true
                    focusable: true
                    enabled: !vpn.busy
                    onClicked: root.submitImportForm()
                  }
                }
              }
            }

            PlainText {
              visible: vpn.installed && vpn.configs.length === 0
              width: parent.width
              text: strings.t("panel.noProfiles")
              color: root.dim
              font.family: root.fontFamily
              font.pixelSize: Style.font.bodySmall
              wrapMode: Text.WordWrap
            }

            Repeater {
              model: vpn.installed ? vpn.configs : []
              ProfileRow {
                required property var modelData
                required property int index
                width: parent.width
                profile: modelData
                rowIndex: index
              }
            }
          }
        }
      }

      Ui.ConfirmDialog {
        id: removeConfirm
        anchors.fill: parent
        z: 20
        opened: root.pendingRemoveProfile !== null
        message: root.pendingRemoveProfile
          ? strings.t("panel.removeConfirmMessage").arg(root.pendingRemoveProfile.name)
          : ""
        cancelText: strings.t("panel.cancel")
        confirmText: strings.t("panel.removeConfirmButton")
        foreground: root.foreground
        background: root.surface
        fontFamily: root.fontFamily
        onOpenedChanged: {
          selectedIndex = 1
          if (opened) forceActiveFocus()
          else keyCatcher.forceActiveFocus()
        }
        Keys.onPressed: function(event) {
          handleKey(event)
          event.accepted = true
        }
        onCanceled: root.pendingRemoveProfile = null
        onConfirmed: {
          var target = root.pendingRemoveProfile
          root.pendingRemoveProfile = null
          if (target) {
            vpn.removeConfig(
              target.path,
              strings.t("panel.removingAction").arg(target.name),
              target.selectionIdentity || vpn.selectionIdentity
            )
          }
        }
      }
    }
  }

  component SessionRow: CursorSurface {
    id: sRow
    property var session: null
    property int rowIndex: 0

    readonly property var sessionStats: session && vpn.stats ? vpn.stats[session.path] : null
    readonly property bool isConnected: session && session.statusKind === "Connected"
    readonly property bool isPaused: session && session.statusKind === "Paused"
    readonly property bool isErr: session && (session.statusKind === "Error" || session.statusKind === "AuthRequired")

    hasCursor: root.cursorActive && root.focusSection === "sessions" && root.sessionIndex === rowIndex
    current: isConnected
    foreground: root.foreground
    fill: root.hoverFill
    currentFill: root.selectedFill

    implicitHeight: sLayout.implicitHeight + Style.spacing.rowPaddingX

    MouseArea {
      anchors.fill: parent
      hoverEnabled: true
      onEntered: {
        root.cursorActive = true
        root.focusSection = "sessions"
        root.sessionIndex = sRow.rowIndex
      }
      onClicked: {
        if (sRow.session && vpn.sessionsAvailable && vpn.capabilities.pauseResume && !vpn.busy) {
          vpn.toggleSessionPause(
            sRow.session,
            strings.t("panel.pausingAction").arg(sRow.session.configName),
            strings.t("panel.resumingAction").arg(sRow.session.configName)
          )
        }
      }
    }

    RowLayout {
      id: sLayout
      anchors.left: parent.left
      anchors.right: parent.right
      anchors.verticalCenter: parent.verticalCenter
      anchors.leftMargin: Style.space(10)
      anchors.rightMargin: Style.space(8)
      spacing: Style.space(8)

      ColumnLayout {
        Layout.fillWidth: true
        spacing: Style.space(2)

        RowLayout {
          Layout.fillWidth: true
          spacing: Style.space(6)

          PlainText {
            text: sRow.isConnected ? "●" : (sRow.isPaused ? "◐" : (sRow.isErr ? "✖" : "◌"))
            color: sRow.isConnected ? root.accent : (sRow.isErr ? root.urgent : root.dim)
            font.family: root.fontFamily
            font.pixelSize: Style.font.bodySmall
          }

          PlainText {
            Layout.fillWidth: true
            text: sRow.session ? sRow.session.configName : ""
            color: root.foreground
            font.family: root.fontFamily
            font.pixelSize: Style.font.body
            font.bold: true
            elide: Text.ElideRight
          }

          PlainText {
            visible: sRow.session && sRow.session.device !== ""
            text: sRow.session ? sRow.session.device : ""
            color: root.accent
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
          }
        }

        PlainText {
          Layout.fillWidth: true
          text: {
            if (!sRow.session) return ""
            var parts = [sRow.session.status || sRow.session.statusKind]
            if (sRow.session.connectedTo) parts.push(sRow.session.connectedTo)
            return parts.join(" · ")
          }
          color: root.dim
          font.family: root.fontFamily
          font.pixelSize: Style.font.caption
          elide: Text.ElideRight
        }

        PlainText {
          visible: sRow.sessionStats !== null && sRow.sessionStats !== undefined
          Layout.fillWidth: true
          text: {
            if (!sRow.sessionStats) return ""
            var rx = Model.formatBytes(sRow.sessionStats.tunBytesIn || sRow.sessionStats.bytesIn, Commons.I18n.formatNumber)
            var tx = Model.formatBytes(sRow.sessionStats.tunBytesOut || sRow.sessionStats.bytesOut, Commons.I18n.formatNumber)
            return "↓ " + rx + "   ↑ " + tx
          }
          color: root.foreground
          font.family: root.fontFamily
          font.pixelSize: Style.font.caption
          elide: Text.ElideRight
        }
      }

      Row {
        spacing: Style.space(2)
        Layout.alignment: Qt.AlignVCenter

        PanelActionButton {
          visible: vpn.capabilities.pauseResume
          iconText: sRow.isPaused ? "▶" : "⏸"
          tooltipText: sRow.isPaused ? strings.t("panel.resumeTooltip") : strings.t("panel.pauseTooltip")
          foreground: root.foreground
          fontFamily: root.fontFamily
          enabled: vpn.sessionsAvailable && !vpn.busy
          onClicked: {
            if (!sRow.session) return
            vpn.toggleSessionPause(
              sRow.session,
              strings.t("panel.pausingAction").arg(sRow.session.configName),
              strings.t("panel.resumingAction").arg(sRow.session.configName)
            )
          }
        }

        PanelActionButton {
          visible: vpn.capabilities.restart
          iconText: "↻"
          tooltipText: strings.t("panel.restartTooltip")
          foreground: root.foreground
          fontFamily: root.fontFamily
          enabled: vpn.sessionsAvailable && !vpn.busy
          onClicked: {
            if (!sRow.session) return
            vpn.restartSession(
              sRow.session.path,
              strings.t("panel.restartingAction").arg(sRow.session.configName),
              sRow.session.selectionIdentity || vpn.selectionIdentity
            )
          }
        }

        PanelActionButton {
          iconText: "✕"
          tooltipText: strings.t("panel.disconnectTooltip")
          foreground: root.foreground
          hoverColor: root.urgent
          fontFamily: root.fontFamily
          enabled: vpn.sessionsAvailable && !vpn.busy
          onClicked: {
            if (!sRow.session) return
            vpn.disconnectSession(
              sRow.session.path,
              strings.t("panel.disconnectingAction").arg(sRow.session.configName),
              sRow.session.selectionIdentity || vpn.selectionIdentity
            )
          }
        }
      }
    }
  }

  component ProfileRow: CursorSurface {
    id: pRow
    property var profile: null
    property int rowIndex: 0

    readonly property bool isActive: root.isProfileActive(profile)
    readonly property bool isValid: profile && profile.valid !== false

    hasCursor: root.cursorActive && root.focusSection === "profiles" && root.profileIndex === rowIndex
    current: isActive
    foreground: root.foreground
    fill: root.hoverFill
    currentFill: root.selectedFill

    implicitHeight: pLayout.implicitHeight + Style.spacing.xl

    MouseArea {
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: pRow.isValid && vpn.configsAvailable && !vpn.busy ? Qt.PointingHandCursor : Qt.ArrowCursor
      enabled: vpn.configsAvailable && !vpn.busy
      onEntered: {
        root.cursorActive = true
        root.focusSection = "profiles"
        root.profileIndex = pRow.rowIndex
      }
      onClicked: {
        if (pRow.profile && pRow.isValid) {
          vpn.connectProfile(
            pRow.profile.path,
            strings.t("panel.connectingAction").arg(pRow.profile.name),
            pRow.profile.selectionIdentity || vpn.selectionIdentity
          )
        }
      }
    }

    RowLayout {
      id: pLayout
      anchors.left: parent.left
      anchors.right: parent.right
      anchors.verticalCenter: parent.verticalCenter
      anchors.leftMargin: Style.space(10)
      anchors.rightMargin: Style.space(10)
      spacing: Style.space(8)

      PlainText {
        text: pRow.isActive ? "●" : "○"
        color: pRow.isActive ? root.accent : root.dim
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
      }

      ColumnLayout {
        Layout.fillWidth: true
        spacing: Style.space(1)

        RowLayout {
          Layout.fillWidth: true
          spacing: Style.space(6)

          PlainText {
            Layout.fillWidth: true
            text: pRow.profile ? pRow.profile.name : ""
            color: pRow.isValid ? root.foreground : root.urgent
            font.family: root.fontFamily
            font.pixelSize: Style.font.body
            font.bold: pRow.isActive
            elide: Text.ElideRight
          }

          PlainText {
            visible: pRow.profile && pRow.profile.dco === true
            text: "[" + strings.t("panel.dcoBadge") + "]"
            color: root.accent
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
          }

          PlainText {
            visible: !pRow.isValid
            text: "[" + strings.t("panel.invalidBadge") + "]"
            color: root.urgent
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
          }
        }

        PlainText {
          Layout.fillWidth: true
          text: {
            if (!pRow.profile) return ""
            var uses = strings.tn("panel.usesCount", pRow.profile.useCount).arg(Commons.I18n.formatNumber(pRow.profile.useCount))
            if (pRow.profile.lastUsed) return uses + " · " + pRow.profile.lastUsed
            return uses
          }
          color: root.dim
          font.family: root.fontFamily
          font.pixelSize: Style.font.caption
          elide: Text.ElideRight
        }
      }

      PlainText {
        visible: !pRow.isActive && pRow.isValid
        text: strings.t("panel.connectHint")
        color: root.dim
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
      }

      PlainText {
        visible: pRow.isActive
        text: strings.t("panel.activeBadge")
        color: root.accent
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
        font.bold: true
      }

      PanelActionButton {
        visible: !pRow.isActive && vpn.capabilities.removeConfig
        iconText: "✕"
        tooltipText: strings.t("panel.removeProfileTooltip")
        foreground: root.foreground
        hoverColor: root.urgent
        fontFamily: root.fontFamily
        enabled: vpn.configsAvailable && vpn.sessionsAvailable && !vpn.busy
        onClicked: {
          if (pRow.profile) {
            root.pendingRemoveProfile = Model.openRemoveConfirm({ selectionIdentity: vpn.selectionIdentity }, pRow.profile)
          }
        }
      }
    }
  }
}
