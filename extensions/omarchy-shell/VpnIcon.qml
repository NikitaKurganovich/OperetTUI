import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui

Item {
  id: root

  property real iconSize: Style.font.icon
  property color color: Commons.Color.foreground
  property color badgeColor: Commons.Color.urgent
  property bool connected: false
  property bool paused: false
  property bool crossed: false
  property bool warning: false

  width: iconSize
  height: iconSize
  implicitWidth: iconSize
  implicitHeight: iconSize

  onColorChanged: canvas.requestPaint()
  onIconSizeChanged: canvas.requestPaint()
  onConnectedChanged: canvas.requestPaint()
  onPausedChanged: canvas.requestPaint()
  onCrossedChanged: canvas.requestPaint()

  Canvas {
    id: canvas
    anchors.fill: parent
    onPaint: {
      var ctx = getContext("2d")
      var w = width
      var h = height
      ctx.clearRect(0, 0, w, h)
      if (w <= 0 || h <= 0) return

      var cx = w * 0.5
      var topY = h * 0.1
      var shoulderY = h * 0.24
      var midY = h * 0.56
      var bottomY = h * 0.9
      var leftX = w * 0.16
      var rightX = w * 0.84
      var strokeW = Math.max(1.4, Math.min(w, h) * 0.12)

      ctx.save()
      ctx.strokeStyle = root.color
      ctx.fillStyle = root.color
      ctx.lineWidth = strokeW
      ctx.lineJoin = "round"
      ctx.lineCap = "round"

      ctx.beginPath()
      ctx.moveTo(cx, topY)
      ctx.lineTo(rightX, shoulderY)
      ctx.lineTo(rightX, midY)
      ctx.quadraticCurveTo(rightX, h * 0.78, cx, bottomY)
      ctx.quadraticCurveTo(leftX, h * 0.78, leftX, midY)
      ctx.lineTo(leftX, shoulderY)
      ctx.closePath()

      if (root.connected) {
        ctx.globalAlpha = 0.24
        ctx.fill()
        ctx.globalAlpha = 1.0
      }
      ctx.stroke()

      if (root.connected) {
        ctx.beginPath()
        ctx.moveTo(w * 0.34, h * 0.52)
        ctx.lineTo(w * 0.46, h * 0.64)
        ctx.lineTo(w * 0.68, h * 0.4)
        ctx.stroke()
      } else if (root.paused) {
        var barH = h * 0.28
        var barTop = h * 0.36
        ctx.beginPath()
        ctx.moveTo(w * 0.41, barTop)
        ctx.lineTo(w * 0.41, barTop + barH)
        ctx.moveTo(w * 0.59, barTop)
        ctx.lineTo(w * 0.59, barTop + barH)
        ctx.stroke()
      }

      ctx.restore()
    }
  }

  Rectangle {
    visible: root.crossed
    anchors.centerIn: parent
    width: parent.width * 1.18
    height: Math.max(1.5, parent.height * 0.13)
    radius: height / 2
    color: root.color
    rotation: -45
  }

  BorderSurface {
    visible: root.warning
    width: Math.max(7, parent.width * 0.42)
    height: width
    radius: width / 2
    color: root.badgeColor
    anchors.right: parent.right
    anchors.bottom: parent.bottom
    borderSpec: Border.flat(Commons.Color.popups.background, 1)

    Text {
      anchors.centerIn: parent
      textFormat: Text.PlainText
      text: "!"
      color: Commons.Color.background
      font.family: Style.font.family
      font.pixelSize: Math.max(6, parent.height * 0.72)
      font.bold: true
    }
  }
}
