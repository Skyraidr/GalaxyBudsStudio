using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Runtime.InteropServices;
using System.Threading;
using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;
using Serilog;

namespace GalaxyBudsClient.Platform.Windows.Impl;

/// <summary>
/// Watches active foreground windows (`SetWinEventHook` / `EVENT_SYSTEM_FOREGROUND`) AND
/// active microphone capture sessions (`IAudioSessionManager2` + `IAudioSessionNotification`)
/// so background VoIP apps (Discord, Teams, Zoom) trigger auto-profiles even when unfocused.
/// </summary>
public sealed partial class WindowsAppProfileWatcher : IAppProfileWatcher
{
    private const uint EventSystemForeground = 0x0003;
    private const uint WineventOutOfContext = 0x0000;
    private const uint WmQuit = 0x0012;
    private const uint WmTimer = 0x0113;
    private const int DeviceStateActive = 0x00000001;
    private const int AudioSessionStateActive = 1;

    private static readonly uint CurrentProcessId = OperatingSystem.IsWindows() ? GetCurrentProcessId() : 0;

    private readonly object _lock = new();
    private Thread? _pumpThread;
    private uint _pumpThreadId;
    private volatile bool _running;
    private bool _disposed;

    private string? _lastForegroundProcess;
    private string[] _lastCaptureProcesses = [];

    public bool IsSupported => OperatingSystem.IsWindows();
    public event EventHandler<AppProfileActivityEvent>? ActivityChanged;

    public void Start()
    {
        if (!IsSupported || _disposed)
            return;

        lock (_lock)
        {
            if (_running)
                return;
            _running = true;
            _pumpThread = new Thread(RunMessagePump)
            {
                Name = "BudsStudio-AppProfileWatcher",
                IsBackground = true
            };
            if (OperatingSystem.IsWindows())
                _pumpThread.SetApartmentState(ApartmentState.STA);
            _pumpThread.Start();
        }
    }

    public void Stop()
    {
        Thread? threadToJoin;
        uint tid;
        lock (_lock)
        {
            if (!_running)
                return;
            _running = false;
            threadToJoin = _pumpThread;
            tid = _pumpThreadId;
            _pumpThread = null;
        }

        if (tid != 0)
        {
            _ = PostThreadMessageW(tid, WmQuit, IntPtr.Zero, IntPtr.Zero);
        }
        threadToJoin?.Join(TimeSpan.FromSeconds(2));
    }

    public void Dispose()
    {
        if (_disposed)
            return;
        _disposed = true;
        Stop();
    }

    private void RunMessagePump()
    {
        _pumpThreadId = GetCurrentThreadId();
        IntPtr hook = IntPtr.Zero;
        nuint timerId = 0;
        var sessionManagers = new List<(IAudioSessionManager2 Mgr, SessionNotificationSink Sink)>();

        try
        {
            // Keep delegate alive for the entire hook lifetime.
            WinEventDelegate callback = OnWinEvent;
            var cbPtr = Marshal.GetFunctionPointerForDelegate(callback);
            hook = SetWinEventHook(
                EventSystemForeground,
                EventSystemForeground,
                IntPtr.Zero,
                cbPtr,
                0,
                0,
                WineventOutOfContext);

            // Register IAudioSessionNotification on all active capture endpoints so new mic sessions notify promptly.
            RegisterCaptureSessionNotifications(sessionManagers);

            // 1.5 s fallback timer catches Inactive -> Active transitions on pre-existing audio sessions.
            timerId = SetTimer(IntPtr.Zero, 0, 1500, IntPtr.Zero);

            // Emit initial snapshot immediately.
            RefreshAndEmitIfChanged();

            while (_running && GetMessageW(out var msg, IntPtr.Zero, 0, 0) > 0)
            {
                if (msg.Message == WmTimer)
                {
                    RefreshAndEmitIfChanged();
                }
                TranslateMessage(in msg);
                DispatchMessageW(in msg);
            }

            GC.KeepAlive(callback);
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "WindowsAppProfileWatcher loop terminated");
        }
        finally
        {
            if (timerId != 0)
                _ = KillTimer(IntPtr.Zero, timerId);
            if (hook != IntPtr.Zero)
                _ = UnhookWinEvent(hook);

            foreach (var (mgr, sink) in sessionManagers)
            {
                try { _ = mgr.UnregisterSessionNotification(sink); } catch { /* best-effort */ }
            }
            sessionManagers.Clear();
            _pumpThreadId = 0;
        }
    }

    private void OnWinEvent(
        IntPtr hWinEventHook,
        uint eventType,
        IntPtr hwnd,
        int idObject,
        int idChild,
        uint dwEventThread,
        uint dwmsEventTime)
    {
        if (eventType == EventSystemForeground)
        {
            RefreshAndEmitIfChanged(hwnd);
        }
    }

    private void RefreshAndEmitIfChanged(IntPtr? knownForegroundHwnd = null)
    {
        try
        {
            var hwnd = knownForegroundHwnd ?? GetForegroundWindow();
            var fg = ResolveWindowProcessName(hwnd);
            var captures = EnumerateActiveCaptureProcesses();

            var fgChanged = !string.Equals(fg, _lastForegroundProcess, StringComparison.OrdinalIgnoreCase);
            var capChanged = !captures.SequenceEqual(_lastCaptureProcesses, StringComparer.OrdinalIgnoreCase);

            if (!fgChanged && !capChanged)
                return;

            _lastForegroundProcess = fg;
            _lastCaptureProcesses = captures;

            ActivityChanged?.Invoke(this, new AppProfileActivityEvent
            {
                ForegroundProcessName = fg,
                ActiveCaptureProcesses = captures
            });
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "WindowsAppProfileWatcher refresh failed");
        }
    }

    private static string? ResolveWindowProcessName(IntPtr hwnd)
    {
        if (hwnd == IntPtr.Zero)
            return null;

        _ = GetWindowThreadProcessId(hwnd, out var pid);
        return ResolveProcessName(pid);
    }

    private static string? ResolveProcessName(uint pid)
    {
        if (pid == 0)
            return null;
        try
        {
            using var proc = Process.GetProcessById((int)pid);
            var name = proc.ProcessName;
            return string.IsNullOrWhiteSpace(name) ? null : $"{name}.exe";
        }
        catch
        {
            return null;
        }
    }

    private void RegisterCaptureSessionNotifications(List<(IAudioSessionManager2 Mgr, SessionNotificationSink Sink)> target)
    {
        try
        {
            var enumerator = (IMMDeviceEnumerator?)new MMDeviceEnumeratorCom();
            if (enumerator == null)
                return;

            enumerator.EnumAudioEndpoints(EDataFlow.eCapture, DeviceStateActive, out var collection);
            if (collection == null)
                return;

            collection.GetCount(out var count);
            var iidMgr2 = typeof(IAudioSessionManager2).GUID;
            for (uint i = 0; i < count; i++)
            {
                try
                {
                    collection.Item(i, out var device);
                    if (device == null)
                        continue;

                    var hr = device.Activate(in iidMgr2, 0x17, IntPtr.Zero, out var obj);
                    if (hr == 0 && obj is IAudioSessionManager2 mgr)
                    {
                        var sink = new SessionNotificationSink(() => RefreshAndEmitIfChanged());
                        if (mgr.RegisterSessionNotification(sink) == 0)
                        {
                            target.Add((mgr, sink));
                        }
                    }
                }
                catch
                {
                    // Skip inaccessible/disconnected capture devices.
                }
            }
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "WindowsAppProfileWatcher: failed registering capture session notifications");
        }
    }

    private static string[] EnumerateActiveCaptureProcesses()
    {
        var results = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        try
        {
            var enumerator = (IMMDeviceEnumerator?)new MMDeviceEnumeratorCom();
            if (enumerator == null)
                return [];

            enumerator.EnumAudioEndpoints(EDataFlow.eCapture, DeviceStateActive, out var collection);
            if (collection == null)
                return [];

            collection.GetCount(out var devCount);
            var iidMgr2 = typeof(IAudioSessionManager2).GUID;

            for (uint d = 0; d < devCount; d++)
            {
                try
                {
                    collection.Item(d, out var device);
                    if (device == null)
                        continue;

                    if (device.Activate(in iidMgr2, 0x17, IntPtr.Zero, out var obj) != 0 || obj is not IAudioSessionManager2 mgr)
                        continue;

                    mgr.GetSessionEnumerator(out var sessionEnum);
                    if (sessionEnum == null)
                        continue;

                    sessionEnum.GetCount(out var sessionCount);
                    for (var s = 0; s < sessionCount; s++)
                    {
                        try
                        {
                            sessionEnum.GetSession(s, out var ctrl);
                            if (ctrl == null)
                                continue;

                            ctrl.GetState(out var state);
                            if (state != AudioSessionStateActive)
                                continue;

                            if (ctrl is IAudioSessionControl2 ctrl2)
                            {
                                ctrl2.GetProcessId(out var pid);
                                // Never match Galaxy Buds Studio's own WASAPI capture handle on Galaxy Buds.
                                if (pid == 0 || pid == CurrentProcessId)
                                    continue;

                                var procName = ResolveProcessName(pid);
                                if (!string.IsNullOrWhiteSpace(procName))
                                    results.Add(procName);
                            }
                        }
                        catch
                        {
                            // Individual session may exit mid-enumeration.
                        }
                    }
                }
                catch
                {
                    // Individual endpoint may disconnect mid-enumeration.
                }
            }
        }
        catch
        {
            // CoreAudio unavailable.
        }

        return results.OrderBy(static x => x, StringComparer.OrdinalIgnoreCase).ToArray();
    }

    private sealed class SessionNotificationSink(Action onCreated) : IAudioSessionNotification
    {
        public int OnSessionCreated(IAudioSessionControl newSession)
        {
            try { onCreated(); } catch { /* never throw across COM boundary */ }
            return 0;
        }
    }

    // -------------------------------------------------------------------------
    // Win32 [LibraryImport] declarations (zero [DllImport])
    // -------------------------------------------------------------------------

    private delegate void WinEventDelegate(
        IntPtr hWinEventHook,
        uint eventType,
        IntPtr hwnd,
        int idObject,
        int idChild,
        uint dwEventThread,
        uint dwmsEventTime);

    [StructLayout(LayoutKind.Sequential)]
    private struct Msg
    {
        public IntPtr Hwnd;
        public uint Message;
        public IntPtr WParam;
        public IntPtr LParam;
        public uint Time;
        public int PtX;
        public int PtY;
    }

    [LibraryImport("user32.dll")]
    private static partial IntPtr SetWinEventHook(
        uint eventMin,
        uint eventMax,
        IntPtr hmodWinEventProc,
        IntPtr lpfnWinEventProc,
        uint idProcess,
        uint idThread,
        uint dwFlags);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool UnhookWinEvent(IntPtr hWinEventHook);

    [LibraryImport("user32.dll")]
    private static partial IntPtr GetForegroundWindow();

    [LibraryImport("user32.dll")]
    private static partial uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

    [LibraryImport("user32.dll")]
    private static partial int GetMessageW(out Msg lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool TranslateMessage(in Msg lpMsg);

    [LibraryImport("user32.dll")]
    private static partial IntPtr DispatchMessageW(in Msg lpMsg);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool PostThreadMessageW(uint idThread, uint msg, IntPtr wParam, IntPtr lParam);

    [LibraryImport("user32.dll")]
    private static partial nuint SetTimer(IntPtr hWnd, nuint nIDEvent, uint uElapse, IntPtr lpTimerFunc);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool KillTimer(IntPtr hWnd, nuint uIDEvent);

    [LibraryImport("kernel32.dll")]
    private static partial uint GetCurrentThreadId();

    [LibraryImport("kernel32.dll")]
    private static partial uint GetCurrentProcessId();

    // -------------------------------------------------------------------------
    // CoreAudio COM interfaces (`IAudioSessionManager2` + `IAudioSessionNotification`)
    // -------------------------------------------------------------------------

    private enum EDataFlow
    {
        eRender = 0,
        eCapture = 1,
        eAll = 2
    }

    [ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
    private class MMDeviceEnumeratorCom { }

    [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("A95664D2-9614-4F35-A746-DE8DB63617E6")]
    private interface IMMDeviceEnumerator
    {
        void EnumAudioEndpoints(EDataFlow dataFlow, int dwStateMask, out IMMDeviceCollection ppDevices);
    }

    [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("0BD7A1BE-7A1A-44DB-8397-CC5392387B5E")]
    private interface IMMDeviceCollection
    {
        void GetCount(out uint pcDevices);
        void Item(uint nDevice, out IMMDevice ppDevice);
    }

    [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("D666063F-1587-4E43-81F1-B948E807363F")]
    private interface IMMDevice
    {
        [PreserveSig]
        int Activate(in Guid iid, int dwClsCtx, IntPtr pActivationParams, [MarshalAs(UnmanagedType.IUnknown)] out object ppInterface);
    }

    [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("641DD20B-4D41-49CC-ABA3-174B9477BB08")]
    private interface IAudioSessionNotification
    {
        [PreserveSig]
        int OnSessionCreated(IAudioSessionControl newSession);
    }

    [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("E2F5BB11-0570-40CA-ACDD-3AA01277DEE8")]
    private interface IAudioSessionEnumerator
    {
        void GetCount(out int sessionCount);
        void GetSession(int sessionCount, out IAudioSessionControl session);
    }

    [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F")]
    private interface IAudioSessionManager2
    {
        // IAudioSessionManager methods (vtable slots 3..4)
        [PreserveSig] int GetAudioSessionControl(IntPtr audioSessionGuid, uint streamFlags, out IntPtr sessionControl);
        [PreserveSig] int GetSimpleAudioVolume(IntPtr audioSessionGuid, uint streamFlags, out IntPtr audioVolume);
        // IAudioSessionManager2 methods (vtable slots 5..9)
        void GetSessionEnumerator(out IAudioSessionEnumerator sessionEnum);
        [PreserveSig] int RegisterSessionNotification(IAudioSessionNotification sessionNotification);
        [PreserveSig] int UnregisterSessionNotification(IAudioSessionNotification sessionNotification);
    }

    [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("F4B1A599-7266-4319-A8CA-E70ACB11E8CD")]
    private interface IAudioSessionControl
    {
        void GetState(out int pRetVal);
    }

    [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("BFB7FF88-7239-4FC9-8FA2-07C950BE9C6D")]
    private interface IAudioSessionControl2
    {
        // IAudioSessionControl methods (vtable slots 3..11)
        void GetState(out int pRetVal);
        void GetDisplayName(out IntPtr pRetVal);
        void SetDisplayName([MarshalAs(UnmanagedType.LPWStr)] string value, IntPtr eventContext);
        void GetIconPath(out IntPtr pRetVal);
        void SetIconPath([MarshalAs(UnmanagedType.LPWStr)] string value, IntPtr eventContext);
        void GetGroupingParam(out Guid pRetVal);
        void SetGroupingParam(in Guid @override, IntPtr eventContext);
        void RegisterAudioSessionNotification(IntPtr newNotifications);
        void UnregisterAudioSessionNotification(IntPtr newNotifications);
        // IAudioSessionControl2 methods (vtable slots 12..16)
        void GetSessionIdentifier(out IntPtr pRetVal);
        void GetSessionInstanceIdentifier(out IntPtr pRetVal);
        void GetProcessId(out uint pRetVal);
    }
}
