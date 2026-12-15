# Reports the volume and mute state of the default output device and sets it
# to full volume, unmuted, or to the level given in dB. For test machines: a
# freshly installed virtual cable can come up silent, and Windows applies an
# output's volume before a loopback capture sees the sound.
#
# Usage: windows-volume.ps1 [-Db LEVEL]
param([float]$Db = 0)
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

[Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioEndpointVolume {
    int RegisterControlChangeNotify(IntPtr notify);
    int UnregisterControlChangeNotify(IntPtr notify);
    int GetChannelCount(out uint count);
    int SetMasterVolumeLevel(float level, Guid context);
    int SetMasterVolumeLevelScalar(float level, Guid context);
    int GetMasterVolumeLevel(out float level);
    int GetMasterVolumeLevelScalar(out float level);
    int SetChannelVolumeLevel(uint channel, float level, Guid context);
    int SetChannelVolumeLevelScalar(uint channel, float level, Guid context);
    int GetChannelVolumeLevel(uint channel, out float level);
    int GetChannelVolumeLevelScalar(uint channel, out float level);
    int SetMute([MarshalAs(UnmanagedType.Bool)] bool mute, Guid context);
    int GetMute([MarshalAs(UnmanagedType.Bool)] out bool mute);
}

[Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDevice {
    int Activate(ref Guid id, int context, IntPtr parameters, out IAudioEndpointVolume volume);
}

[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDeviceEnumerator {
    int EnumAudioEndpoints(int flow, int states, out IntPtr devices);
    int GetDefaultAudioEndpoint(int flow, int role, out IMMDevice device);
}

[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
class MMDeviceEnumerator { }

public static class DefaultOutput {
    static IAudioEndpointVolume Volume() {
        IMMDeviceEnumerator devices = (IMMDeviceEnumerator)new MMDeviceEnumerator();
        IMMDevice device;
        Marshal.ThrowExceptionForHR(devices.GetDefaultAudioEndpoint(0, 1, out device));
        Guid id = typeof(IAudioEndpointVolume).GUID;
        IAudioEndpointVolume volume;
        Marshal.ThrowExceptionForHR(device.Activate(ref id, 23, IntPtr.Zero, out volume));
        return volume;
    }
    public static string Describe() {
        float level; bool mute;
        IAudioEndpointVolume volume = Volume();
        float db;
        Marshal.ThrowExceptionForHR(volume.GetMasterVolumeLevelScalar(out level));
        Marshal.ThrowExceptionForHR(volume.GetMasterVolumeLevel(out db));
        Marshal.ThrowExceptionForHR(volume.GetMute(out mute));
        return "volume " + Math.Round(level * 100) + " % (" + Math.Round(db, 1) + " dB), " + (mute ? "muted" : "not muted");
    }
    public static void Open(float db) {
        IAudioEndpointVolume volume = Volume();
        if (db >= 0) {
            Marshal.ThrowExceptionForHR(volume.SetMasterVolumeLevelScalar(1.0f, Guid.Empty));
        } else {
            Marshal.ThrowExceptionForHR(volume.SetMasterVolumeLevel(db, Guid.Empty));
        }
        Marshal.ThrowExceptionForHR(volume.SetMute(false, Guid.Empty));
    }
}
'@
Write-Host "default output before:" ([DefaultOutput]::Describe())
[DefaultOutput]::Open($Db)
Write-Host "default output now:   " ([DefaultOutput]::Describe())
