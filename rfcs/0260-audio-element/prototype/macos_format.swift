// The default devices' settings, asked of Core Audio itself: whether
// cpal changes them. `swift macos_format.swift`
import CoreAudio

func get<T>(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector,
            _ scope: AudioObjectPropertyScope, _ value: T) -> T {
    var address = AudioObjectPropertyAddress(
        mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain)
    var value = value
    var size = UInt32(MemoryLayout<T>.size)
    let status = withUnsafeMutablePointer(to: &value) {
        AudioObjectGetPropertyData(object, &address, 0, nil, &size, $0)
    }
    if status != noErr { print("property \(selector): error \(status)") }
    return value
}

func show(_ what: String, _ format: AudioStreamBasicDescription) {
    print("\(what): \(format.mSampleRate) Hz, \(format.mChannelsPerFrame) channels, "
        + "\(format.mBitsPerChannel) bits, flags \(format.mFormatFlags)")
}

let global = kAudioObjectPropertyScopeGlobal
for (what, which, out) in [
    ("out", kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyScopeOutput),
    ("in", kAudioHardwarePropertyDefaultInputDevice, kAudioObjectPropertyScopeInput),
] {
    let device = get(AudioObjectID(kAudioObjectSystemObject), which, global, AudioObjectID(0))
    let stream = get(device, kAudioDevicePropertyStreams, out, AudioObjectID(0))
    print("\(what): device \(device), nominal \(get(device, kAudioDevicePropertyNominalSampleRate, global, 0.0)) Hz")
    let empty = AudioStreamBasicDescription()
    show("physical", get(stream, kAudioStreamPropertyPhysicalFormat, global, empty))
    show("virtual ", get(stream, kAudioStreamPropertyVirtualFormat, global, empty))
    print("buffer \(get(device, kAudioDevicePropertyBufferFrameSize, global, UInt32(0))) frames, "
        + "device latency \(get(device, kAudioDevicePropertyLatency, out, UInt32(0))), "
        + "safety offset \(get(device, kAudioDevicePropertySafetyOffset, out, UInt32(0))), "
        + "stream latency \(get(stream, kAudioStreamPropertyLatency, global, UInt32(0)))")
}
