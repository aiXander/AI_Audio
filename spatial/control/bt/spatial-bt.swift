// spatial-bt: the control room's Bluetooth helper (IOBluetooth), JSON on stdout.
//   spatial-bt list               paired audio devices: [{address, name, connected, kind}]
//   spatial-bt connect <address>  connect a paired device: {"ok": true} or {"ok": false, "error": …}
// The server builds it with swiftc (Info.plist embedded: macOS kills any process touching
// Bluetooth whose responsible app lacks NSBluetoothAlwaysUsageDescription, and the terminal
// running the server has none) and launches it as its own responsible process (bt.rs).
import Foundation
import IOBluetooth

func emit(_ v: Any) {
  let d = try! JSONSerialization.data(withJSONObject: v)
  FileHandle.standardOutput.write(d)
  FileHandle.standardOutput.write("\n".data(using: .utf8)!)
}

// Bluetooth class of device: major 4 = audio/video; minor 5 loudspeaker, 6 headphones, 1/2 headset.
func kind(_ d: IOBluetoothDevice) -> String? {
  guard d.deviceClassMajor == 4 else { return nil }
  switch d.deviceClassMinor {
  case 5: return "speaker"
  case 6: return "headphones"
  case 1, 2: return "headset"
  default: return "audio"
  }
}

let args = CommandLine.arguments
switch args.count > 1 ? args[1] : "" {
case "list":
  let paired = (IOBluetoothDevice.pairedDevices() as? [IOBluetoothDevice]) ?? []
  emit(paired.compactMap { d -> [String: Any]? in
    guard let k = kind(d), let a = d.addressString else { return nil }
    return ["address": a, "name": d.name ?? a, "connected": d.isConnected(), "kind": k]
  })
case "connect" where args.count > 2:
  guard let d = IOBluetoothDevice(addressString: args[2]) else {
    emit(["ok": false, "error": "no device \(args[2])"]); exit(1)
  }
  if d.isConnected() { emit(["ok": true]); exit(0) }
  let r = d.openConnection()
  if r == kIOReturnSuccess { emit(["ok": true]) }
  else { emit(["ok": false, "error": "not reachable (is it on and in range?) [IOReturn \(r)]"]); exit(1) }
default:
  FileHandle.standardError.write("usage: spatial-bt list | connect <address>\n".data(using: .utf8)!)
  exit(2)
}
