import CoreGraphics
import Foundation

let pid = Int32(CommandLine.arguments[1])!
let list = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as! [[String: Any]]
for w in list {
    if let owner = w["kCGWindowOwnerPID"] as? Int32, owner == pid, let layer = w["kCGWindowLayer"] as? Int, layer == 0 {
        print(w["kCGWindowNumber"]!)
        exit(0)
    }
}
exit(1)
