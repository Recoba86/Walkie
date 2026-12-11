# Reads the default capture endpoint's Windows volume and mute flag through
# CoreAudio's IAudioEndpointVolume. Read-only: it changes nothing.
$ErrorActionPreference = "Stop"

$code = @"
using System;
using System.Runtime.InteropServices;

[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
class MMDeviceEnumeratorComObject { }

[ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDeviceEnumerator
{
    int NotImpl_EnumAudioEndpoints();
    int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice device);
}

[ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDevice
{
    int Activate(ref Guid id, int clsCtx, IntPtr activationParams, out IAudioEndpointVolume volume);
    int OpenPropertyStore(int access, out IntPtr store);
    int GetId(out IntPtr id);
    int GetState(out int state);
}

[ComImport, Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioEndpointVolume
{
    int RegisterControlChangeNotify(IntPtr notify);
    int UnregisterControlChangeNotify(IntPtr notify);
    int GetChannelCount(out uint count);
    int SetMasterVolumeLevel(float db, Guid ctx);
    int SetMasterVolumeLevelScalar(float level, Guid ctx);
    int GetMasterVolumeLevel(out float db);
    int GetMasterVolumeLevelScalar(out float level);
    int SetChannelVolumeLevel(uint ch, float db, Guid ctx);
    int SetChannelVolumeLevelScalar(uint ch, float level, Guid ctx);
    int GetChannelVolumeLevel(uint ch, out float db);
    int GetChannelVolumeLevelScalar(uint ch, out float level);
    int SetMute(int mute, Guid ctx);
    int GetMute(out int mute);
}

public static class MicProbe
{
    public static string Report(int dataFlow)
    {
        var enumerator = (IMMDeviceEnumerator)new MMDeviceEnumeratorComObject();
        IMMDevice device;
        // eRender = 0, eCapture = 1; eConsole = 0, eMultimedia = 1, eCommunications = 2
        int hr = enumerator.GetDefaultAudioEndpoint(dataFlow, 0, out device);
        if (hr != 0) return "no default endpoint (hr=0x" + hr.ToString("X8") + ")";
        var iid = new Guid("5CDF2C82-841E-4546-9722-0CF74078229A");
        IAudioEndpointVolume volume;
        hr = device.Activate(ref iid, 23 /*CLSCTX_ALL*/, IntPtr.Zero, out volume);
        if (hr != 0) return "activate failed (hr=0x" + hr.ToString("X8") + ")";
        float level;
        int muted;
        volume.GetMasterVolumeLevelScalar(out level);
        volume.GetMute(out muted);
        uint channels;
        volume.GetChannelCount(out channels);
        return string.Format("level {0:P0}, mute {1}, {2} channel(s)", level, muted != 0 ? "ON" : "off", channels);
    }
}
"@

Add-Type -TypeDefinition $code -Language CSharp
"capture endpoint : " + [MicProbe]::Report(1)
"render endpoint  : " + [MicProbe]::Report(0)
