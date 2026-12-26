param(
    [string]$Directory = (Join-Path (Split-Path -Parent $PSScriptRoot) 'dist\windows-x64'),
    [switch]$UseCurrentDesktop
)

$ErrorActionPreference = 'Stop'

$dist = (Resolve-Path -LiteralPath $Directory -ErrorAction Stop).Path
foreach ($name in @('OpenShazam.exe', 'OpenShazam.SettingsHost.dll', 'Microsoft.WindowsAppRuntime.Bootstrap.dll')) {
    $path = Join-Path $dist $name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Missing $path. Run tools/build-windows.ps1 first."
    }
}

# Run on an isolated, non-visible desktop. This checks the same STA,
# DispatcherQueue, Windows.UI.Composition, Windows App SDK bootstrap, and
# WinUI XAML host initialization order without interacting with the user's UI.
$source = @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Drawing;
using System.Drawing.Imaging;
using System.Windows.Automation;

public static class OpenShazamSettingsHostSmoke
{
    [StructLayout(LayoutKind.Sequential)]
    public struct DispatcherQueueOptions
    {
        public uint Size;
        public uint ThreadType;
        public uint ApartmentType;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct Message
    {
        public IntPtr Window;
        public uint Id;
        public UIntPtr WParam;
        public IntPtr LParam;
        public uint Time;
        public int X;
        public int Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct Rect
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct MonitorInfo
    {
        public uint Size;
        public Rect Monitor;
        public Rect Work;
        public uint Flags;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct Point
    {
        public int X;
        public int Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct MinMaxInfo
    {
        public Point Reserved;
        public Point MaxSize;
        public Point MaxPosition;
        public Point MinTrackSize;
        public Point MaxTrackSize;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct SettingsHistoryItem
    {
        public IntPtr Title;
        public IntPtr Artist;
        public IntPtr RecognizedAt;
        public IntPtr PageUrl;
    }

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int BootstrapInitialize(uint release, [MarshalAs(UnmanagedType.LPWStr)] string tag, ulong minVersion);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate void BootstrapShutdown();
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int SettingsShow(IntPtr owner, uint appearanceMode,
        uint shortcutModifiers, uint shortcutKey, uint languageId,
        [MarshalAs(UnmanagedType.LPWStr)] string version);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate void SettingsSetHistory(IntPtr items, UIntPtr count);
    [StructLayout(LayoutKind.Sequential)]
    private struct SettingsHistoryDiagnostics
    {
        public UIntPtr SnapshotCount;
        public UIntPtr RenderedCount;
        public int SelectedPage;
        public int HistoryVisible;
        public int RefreshError;
        public double HistoryViewerWidth;
        public double HistoryViewerHeight;
        public double HistoryItemsWidth;
        public double HistoryItemsHeight;
    }
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate void SettingsGetHistoryDiagnostics(out SettingsHistoryDiagnostics diagnostics);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate IntPtr SettingsFailureStage();
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate void SettingsShutdown();
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int SettingsCaptionButtonsAreTransparent();

    private const uint LoadLibrarySearchDllLoadDir = 0x00000100;
    private const uint LoadLibrarySearchSystem32 = 0x00000800;
    private const uint ProductDllSearchFlags = LoadLibrarySearchDllLoadDir | LoadLibrarySearchSystem32;

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateDesktopW(string name, IntPtr device, IntPtr mode, uint flags, uint access, IntPtr security);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool SetThreadDesktop(IntPtr desktop);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool CloseDesktop(IntPtr desktop);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWindowExW(uint exStyle, string className, string title, uint style, int x, int y, int width, int height, IntPtr parent, IntPtr menu, IntPtr instance, IntPtr parameter);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr FindWindowW(string className, string windowName);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr FindWindowExW(IntPtr parent, IntPtr childAfter, IntPtr className, IntPtr windowName);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr GetParent(IntPtr window);
    [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW", SetLastError = true)]
    private static extern IntPtr GetWindowLongPtrW(IntPtr window, int index);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool IsZoomed(IntPtr window);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool ShowWindow(IntPtr window, int command);
    [DllImport("user32.dll")]
    private static extern IntPtr GetActiveWindow();
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr MonitorFromWindow(IntPtr window, uint flags);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool GetMonitorInfoW(IntPtr monitor, ref MonitorInfo info);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool SetWindowPos(IntPtr window, IntPtr insertAfter,
        int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll", EntryPoint = "SendMessageW", SetLastError = true)]
    private static extern IntPtr SendMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("dwmapi.dll", SetLastError = true)]
    private static extern int DwmGetWindowAttribute(IntPtr window, uint attribute, out int value, uint size);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool PrintWindow(IntPtr window, IntPtr deviceContext, uint flags);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool DestroyWindow(IntPtr window);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool PeekMessageW(out Message message, IntPtr window, uint min, uint max, uint remove);
    [DllImport("user32.dll")]
    private static extern bool TranslateMessage(ref Message message);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr DispatchMessageW(ref Message message);

    [DllImport("kernel32.dll", EntryPoint = "LoadLibraryExW", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr LoadLibraryExW(string path, IntPtr file, uint flags);
    [DllImport("kernel32.dll", CharSet = CharSet.Ansi, SetLastError = true)]
    private static extern IntPtr GetProcAddress(IntPtr module, string name);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool FreeLibrary(IntPtr module);
    [DllImport("ole32.dll")]
    private static extern int CoInitializeEx(IntPtr reserved, uint apartment);
    [DllImport("ole32.dll")]
    private static extern void CoUninitialize();
    [DllImport("combase.dll", CharSet = CharSet.Unicode)]
    private static extern int WindowsCreateString(string value, uint length, out IntPtr hstring);
    [DllImport("combase.dll")]
    private static extern int WindowsDeleteString(IntPtr hstring);
    [DllImport("combase.dll")]
    private static extern int RoActivateInstance(IntPtr className, out IntPtr instance);
    [DllImport("CoreMessaging.dll", EntryPoint = "CreateDispatcherQueueController")]
    private static extern int CreateDispatcherQueueController(DispatcherQueueOptions options, out IntPtr controller);

    public static string Run(string directory, bool useCurrentDesktop)
    {
        string stage = "create STA thread";
        string error = null;
        string pixelSummary = "pixel check not run";
        string minimumSizeSummary = "minimum size check not run";
        string dpiChangeSummary = "DPI change message check not run";
        string alignmentSummary = "alignment check not run";
        string appearanceDropdownSummary = "appearance dropdown check not run";
        string historySummary = "history check not run";
        string closeActivationSummary = "close activation check not run";
        string settingsWindowSummary = "Settings window lifecycle check not run";
        IntPtr desktop = IntPtr.Zero;
        var thread = new Thread(() =>
        {
            IntPtr queue = IntPtr.Zero;
            IntPtr compositor = IntPtr.Zero;
            IntPtr uiSettings = IntPtr.Zero;
            IntPtr bootstrap = IntPtr.Zero;
            IntPtr settingsHost = IntPtr.Zero;
            IntPtr owner = IntPtr.Zero;
            bool comInitialized = false;
            bool bootstrapInitialized = false;
            SettingsShutdown shutdownSettings = null;
            BootstrapShutdown shutdownBootstrap = null;
            try
            {
                if (useCurrentDesktop)
                {
                    stage = "select current interactive desktop";
                }
                else
                {
                    stage = "select isolated desktop";
                    desktop = CreateDesktopW("OpenShazamSettingsSmoke-" + Guid.NewGuid().ToString("N"), IntPtr.Zero, IntPtr.Zero, 0, 0x02000000, IntPtr.Zero);
                    if (desktop == IntPtr.Zero) throw new InvalidOperationException("CreateDesktopW: " + Marshal.GetLastWin32Error());
                    if (!SetThreadDesktop(desktop)) throw new InvalidOperationException("SetThreadDesktop: " + Marshal.GetLastWin32Error());
                }

                stage = "initialize STA";
                int hr = CoInitializeEx(IntPtr.Zero, 2);
                if (hr < 0) Marshal.ThrowExceptionForHR(hr);
                comInitialized = true;

                stage = "create DispatcherQueue";
                var options = new DispatcherQueueOptions
                {
                    Size = (uint)Marshal.SizeOf(typeof(DispatcherQueueOptions)),
                    ThreadType = 2,
                    ApartmentType = 2,
                };
                hr = CreateDispatcherQueueController(options, out queue);
                if (hr < 0) Marshal.ThrowExceptionForHR(hr);

                stage = "activate Windows Composition Compositor";
                compositor = Activate("Windows.UI.Composition.Compositor");
                stage = "activate Windows UISettings";
                uiSettings = Activate("Windows.UI.ViewManagement.UISettings");

                stage = "load Windows App SDK bootstrapper";
                bootstrap = LoadLibraryExW(System.IO.Path.Combine(directory, "Microsoft.WindowsAppRuntime.Bootstrap.dll"), IntPtr.Zero, ProductDllSearchFlags);
                if (bootstrap == IntPtr.Zero) throw new InvalidOperationException("Load bootstrapper: " + Marshal.GetLastWin32Error());
                var initialize = Marshal.GetDelegateForFunctionPointer<BootstrapInitialize>(GetProcAddress(bootstrap, "MddBootstrapInitialize"));
                shutdownBootstrap = Marshal.GetDelegateForFunctionPointer<BootstrapShutdown>(GetProcAddress(bootstrap, "MddBootstrapShutdown"));

                stage = "initialize Windows App SDK 1.8";
                hr = initialize(0x00010008, "", 0x1F40032608CC0000UL);
                if (hr < 0) Marshal.ThrowExceptionForHR(hr);
                bootstrapInitialized = true;

                stage = "load WinUI Settings host";
                settingsHost = LoadLibraryExW(System.IO.Path.Combine(directory, "OpenShazam.SettingsHost.dll"), IntPtr.Zero, ProductDllSearchFlags);
                if (settingsHost == IntPtr.Zero) throw new InvalidOperationException("Load Settings host: " + Marshal.GetLastWin32Error());
                var show = Marshal.GetDelegateForFunctionPointer<SettingsShow>(GetProcAddress(settingsHost, "OpenShazamSettingsShow"));
                var setHistory = Marshal.GetDelegateForFunctionPointer<SettingsSetHistory>(GetProcAddress(settingsHost, "OpenShazamSettingsSetHistory"));
                var getHistoryDiagnostics = Marshal.GetDelegateForFunctionPointer<SettingsGetHistoryDiagnostics>(GetProcAddress(settingsHost, "OpenShazamSettingsGetHistoryDiagnostics"));
                var getFailureStage = Marshal.GetDelegateForFunctionPointer<SettingsFailureStage>(GetProcAddress(settingsHost, "OpenShazamSettingsGetLastFailureStage"));
                var captionButtonsTransparent = Marshal.GetDelegateForFunctionPointer<SettingsCaptionButtonsAreTransparent>(GetProcAddress(settingsHost, "OpenShazamSettingsCaptionButtonsAreTransparent"));
                shutdownSettings = Marshal.GetDelegateForFunctionPointer<SettingsShutdown>(GetProcAddress(settingsHost, "OpenShazamSettingsShutdown"));

                stage = "create visible isolated-desktop owner window";
                owner = CreateWindowExW(0, "STATIC", "OpenShazam settings smoke owner", 0x10000000, 0, 0, 100, 100, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
                if (owner == IntPtr.Zero) throw new InvalidOperationException("Create owner window: " + Marshal.GetLastWin32Error());

                stage = "initialize and show XAML host";
                hr = show(owner, 2, 0x03, 0x53, 2, "0.1.1"); // Dark theme, Ctrl+Alt+S, English.
                if (hr < 0)
                {
                    string nativeStage = Marshal.PtrToStringUni(getFailureStage()) ?? "unknown native stage";
                    throw new InvalidOperationException(
                        "Settings host returned HRESULT 0x" + hr.ToString("X8") +
                        " while executing: " + nativeStage);
                }

                stage = "seed more than one hundred Settings history rows";
                const int settingsHistoryCount = 165;
                int historyItemSize = Marshal.SizeOf(typeof(SettingsHistoryItem));
                IntPtr historyItems = Marshal.AllocHGlobal(historyItemSize * settingsHistoryCount);
                var historyStrings = new List<IntPtr>(settingsHistoryCount * 4);
                try
                {
                    for (int index = 0; index < settingsHistoryCount; index++)
                    {
                        var item = new SettingsHistoryItem
                        {
                            Title = Marshal.StringToHGlobalUni(
                                "OpenShazam history smoke row " + index.ToString("D3")),
                            Artist = Marshal.StringToHGlobalUni("Settings host integration test"),
                            RecognizedAt = Marshal.StringToHGlobalUni("2026-12-26 12:00"),
                            PageUrl = Marshal.StringToHGlobalUni(String.Empty),
                        };
                        historyStrings.Add(item.Title);
                        historyStrings.Add(item.Artist);
                        historyStrings.Add(item.RecognizedAt);
                        historyStrings.Add(item.PageUrl);
                        Marshal.StructureToPtr(
                            item, IntPtr.Add(historyItems, historyItemSize * index), false);
                    }
                    setHistory(historyItems, new UIntPtr((uint)settingsHistoryCount));
                }
                finally
                {
                    Marshal.FreeHGlobal(historyItems);
                    foreach (IntPtr value in historyStrings) Marshal.FreeHGlobal(value);
                }

                stage = "pump hidden desktop for XAML callbacks";
                var deadline = DateTime.UtcNow.AddMilliseconds(1500);
                while (DateTime.UtcNow < deadline)
                {
                    Message message;
                    while (PeekMessageW(out message, IntPtr.Zero, 0, 0, 1))
                    {
                        TranslateMessage(ref message);
                        DispatchMessageW(ref message);
                    }
                    Thread.Sleep(10);
                }

                stage = "verify visible WinUI island child window";
                IntPtr settingsWindow = FindWindowW("OpenShazamWinUI3Preferences", null);
                if (settingsWindow == IntPtr.Zero || !IsWindowVisible(settingsWindow))
                    throw new InvalidOperationException("Settings top-level window was not visible.");
                if (IsWindowVisible(owner))
                    throw new InvalidOperationException(
                        "The popup owner should be hidden at the same time Settings is uncloaked.");
                IntPtr settingsMonitor = MonitorFromWindow(settingsWindow, 2); // MONITOR_DEFAULTTONEAREST
                IntPtr ownerMonitor = MonitorFromWindow(owner, 2);
                uint dpi = GetDpiForWindow(settingsWindow);
                uint ownerDpi = GetDpiForWindow(owner);
                if (settingsMonitor == IntPtr.Zero || settingsMonitor != ownerMonitor || dpi != ownerDpi)
                    throw new InvalidOperationException(
                        "Settings should open on the popup monitor at its DPI. " +
                        "ownerDpi=" + ownerDpi + "; settingsDpi=" + dpi + "; ownerMonitor=" +
                        ownerMonitor + "; settingsMonitor=" + settingsMonitor);
                Rect settingsBounds;
                var monitorInfo = new MonitorInfo { Size = (uint)Marshal.SizeOf(typeof(MonitorInfo)) };
                if (!GetWindowRect(settingsWindow, out settingsBounds) ||
                    !GetMonitorInfoW(settingsMonitor, ref monitorInfo))
                    throw new InvalidOperationException(
                        "Could not read the popup monitor or Settings bounds. " + Marshal.GetLastWin32Error());
                int workCenterX = (monitorInfo.Work.Left + monitorInfo.Work.Right) / 2;
                int workCenterY = (monitorInfo.Work.Top + monitorInfo.Work.Bottom) / 2;
                int settingsCenterX = (settingsBounds.Left + settingsBounds.Right) / 2;
                int settingsCenterY = (settingsBounds.Top + settingsBounds.Bottom) / 2;
                if (Math.Abs(settingsCenterX - workCenterX) > 2 ||
                    Math.Abs(settingsCenterY - workCenterY) > 2)
                    throw new InvalidOperationException(
                        "Settings should be centered on the popup monitor work area. " +
                        "windowCenter=" + settingsCenterX + "," + settingsCenterY +
                        "; monitorCenter=" + workCenterX + "," + workCenterY);
                int cloakState;
                int cloakHr = DwmGetWindowAttribute(settingsWindow, 14, out cloakState, sizeof(int));
                if (cloakHr < 0 || cloakState != 0)
                    throw new InvalidOperationException(
                        "Settings remained DWM-cloaked after the first-frame/fallback reveal. " +
                        "HRESULT=0x" + cloakHr.ToString("X8") + "; cloaked=" + cloakState);
                if (captionButtonsTransparent() == 0)
                    throw new InvalidOperationException(
                        "Caption-button backgrounds were not transparent in the selected dark theme.");
                settingsWindowSummary = "popupAndSettingsUseSameMonitor=true; DPI=" + dpi +
                    "; centeredOnWorkArea=true; ownerHiddenAtReveal=true; cloakCleared=true; captionTransparent=dark";
                stage = "verify DPI-aware minimum client size";
                IntPtr minMaxBuffer = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(MinMaxInfo)));
                MinMaxInfo minMax;
                try
                {
                    Marshal.StructureToPtr(new MinMaxInfo(), minMaxBuffer, false);
                    SendMessage(settingsWindow, 0x0024, IntPtr.Zero, minMaxBuffer); // WM_GETMINMAXINFO
                    minMax = Marshal.PtrToStructure<MinMaxInfo>(minMaxBuffer);
                }
                finally
                {
                    Marshal.FreeHGlobal(minMaxBuffer);
                }
                if (dpi < 96) dpi = 96;
                int minimumClientWidth = (int)Math.Ceiling(690.0 * dpi / 96.0);
                int minimumClientHeight = (int)Math.Ceiling(320.0 * dpi / 96.0);
                if (minMax.MinTrackSize.X <= minimumClientWidth ||
                    minMax.MinTrackSize.Y <= minimumClientHeight)
                    throw new InvalidOperationException(
                        "Minimum outer tracking bounds do not preserve the required client area. " +
                        "DPI=" + dpi + "; minTrack=" + minMax.MinTrackSize.X + "x" + minMax.MinTrackSize.Y +
                        "; minimumClient=" + minimumClientWidth + "x" + minimumClientHeight);
                minimumSizeSummary = "DPI=" + dpi + "; minimumOuterTrack=" +
                    minMax.MinTrackSize.X + "x" + minMax.MinTrackSize.Y +
                    "; minimumClient=" + minimumClientWidth + "x" + minimumClientHeight;
                if (!SetWindowPos(settingsWindow, IntPtr.Zero, 0, 0,
                    minMax.MinTrackSize.X, minMax.MinTrackSize.Y, 0x0016))
                    throw new InvalidOperationException(
                        "Could not resize the hidden Settings window to its minimum track size. " +
                        Marshal.GetLastWin32Error());
                var resizeDeadline = DateTime.UtcNow.AddMilliseconds(300);
                while (DateTime.UtcNow < resizeDeadline)
                {
                    Message resizeMessage;
                    while (PeekMessageW(out resizeMessage, IntPtr.Zero, 0, 0, 1))
                    {
                        TranslateMessage(ref resizeMessage);
                        DispatchMessageW(ref resizeMessage);
                    }
                    Thread.Sleep(10);
                }
                minimumSizeSummary += "; resizedToMinimumOuterTrack=true";

                stage = "verify WM_DPICHANGED applies the proposed window bounds";
                Rect suggestedDpiBounds = new Rect
                {
                    Left = 24,
                    Top = 32,
                    Right = 24 + minMax.MinTrackSize.X + 80,
                    Bottom = 32 + minMax.MinTrackSize.Y + 60,
                };
                IntPtr dpiBoundsBuffer = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(Rect)));
                Rect appliedDpiBounds;
                try
                {
                    Marshal.StructureToPtr(suggestedDpiBounds, dpiBoundsBuffer, false);
                    // Exercise the per-monitor DPI transition handler with 144 DPI.
                    SendMessage(settingsWindow, 0x02E0,
                        new IntPtr((144 << 16) | 144), dpiBoundsBuffer); // WM_DPICHANGED
                    if (!GetWindowRect(settingsWindow, out appliedDpiBounds))
                        throw new InvalidOperationException(
                            "Could not read the Settings bounds after WM_DPICHANGED. " +
                            Marshal.GetLastWin32Error());
                }
                finally
                {
                    Marshal.FreeHGlobal(dpiBoundsBuffer);
                }
                if (appliedDpiBounds.Left != suggestedDpiBounds.Left ||
                    appliedDpiBounds.Top != suggestedDpiBounds.Top ||
                    appliedDpiBounds.Right != suggestedDpiBounds.Right ||
                    appliedDpiBounds.Bottom != suggestedDpiBounds.Bottom)
                    throw new InvalidOperationException(
                        "The Settings host did not apply the WM_DPICHANGED suggested bounds. " +
                        "expected=" + suggestedDpiBounds.Left + "," + suggestedDpiBounds.Top + "," +
                            suggestedDpiBounds.Right + "," + suggestedDpiBounds.Bottom +
                        "; actual=" + appliedDpiBounds.Left + "," + appliedDpiBounds.Top + "," +
                            appliedDpiBounds.Right + "," + appliedDpiBounds.Bottom);
                Rect beforeInvalidDpiBounds;
                if (!GetWindowRect(settingsWindow, out beforeInvalidDpiBounds))
                    throw new InvalidOperationException(
                        "Could not read the Settings bounds before testing an invalid DPI rectangle. " +
                        Marshal.GetLastWin32Error());
                Rect invalidDpiBounds = new Rect
                {
                    Left = 0,
                    Top = 0,
                    Right = 32769,
                    Bottom = 400,
                };
                IntPtr invalidDpiBoundsBuffer = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(Rect)));
                Rect afterInvalidDpiBounds;
                try
                {
                    Marshal.StructureToPtr(invalidDpiBounds, invalidDpiBoundsBuffer, false);
                    SendMessage(settingsWindow, 0x02E0,
                        new IntPtr((144 << 16) | 144), invalidDpiBoundsBuffer); // WM_DPICHANGED
                    if (!GetWindowRect(settingsWindow, out afterInvalidDpiBounds))
                        throw new InvalidOperationException(
                            "Could not read the Settings bounds after rejecting an invalid DPI rectangle. " +
                            Marshal.GetLastWin32Error());
                }
                finally
                {
                    Marshal.FreeHGlobal(invalidDpiBoundsBuffer);
                }
                if (afterInvalidDpiBounds.Left != beforeInvalidDpiBounds.Left ||
                    afterInvalidDpiBounds.Top != beforeInvalidDpiBounds.Top ||
                    afterInvalidDpiBounds.Right != beforeInvalidDpiBounds.Right ||
                    afterInvalidDpiBounds.Bottom != beforeInvalidDpiBounds.Bottom)
                    throw new InvalidOperationException(
                        "The Settings host applied an invalid oversized DPI rectangle.");
                dpiChangeSummary =
                    "simulatedDpi=144; suggestedBoundsApplied=true; oversizedBoundsIgnored=true";

                IntPtr islandWindow = FindWindowExW(settingsWindow, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
                if (islandWindow == IntPtr.Zero || !IsWindowVisible(islandWindow))
                    throw new InvalidOperationException("WinUI island child window was not visible.");
                long islandStyle = GetWindowLongPtrW(islandWindow, -16).ToInt64();
                if (GetParent(islandWindow) != settingsWindow || (islandStyle & 0x40000000L) == 0)
                    throw new InvalidOperationException(
                        "WinUI site HWND is not a WS_CHILD of the Settings host. " +
                        "parent=" + GetParent(islandWindow) + "; style=0x" + islandStyle.ToString("X"));
                Rect islandRect;
                if (!GetWindowRect(islandWindow, out islandRect) ||
                    islandRect.Right <= islandRect.Left || islandRect.Bottom <= islandRect.Top)
                    throw new InvalidOperationException("WinUI island child window had empty bounds.");

                stage = "verify Settings controls in the accessibility tree";
                AutomationElement islandRoot = AutomationElement.FromHandle(islandWindow);
                if (islandRoot == null)
                    throw new InvalidOperationException("WinUI island has no UI Automation root.");
                AutomationElement hostRoot = AutomationElement.FromHandle(settingsWindow);
                AutomationElementCollection descendants = hostRoot.FindAll(
                    TreeScope.Descendants, Condition.TrueCondition);
                bool startupToggleFound = false;
                bool startupReadFailureFound = false;
                bool startupReadFailureMessageFound = false;
                bool appearanceSelectorFound = false;
                bool languageSelectorFound = false;
                bool appearanceLabelFound = false;
                bool updateActionFound = false;
                bool automaticUpdateToggleFound = false;
                bool startupStatusValueFound = false;
                AutomationElement startupDescription = null;
                AutomationElement appearanceDescription = null;
                AutomationElement languageDescription = null;
                AutomationElement startupToggle = null;
                AutomationElement startupLabel = null;
                AutomationElement startupStatusValue = null;
                AutomationElement appearanceSelector = null;
                AutomationElement languageSelector = null;
                AutomationElement automaticUpdateToggle = null;
                AutomationElement updateActionButton = null;
                StringBuilder names = new StringBuilder();
                for (int i = 0; i < descendants.Count; i++)
                {
                    string name = descendants[i].Current.Name;
                    if (!String.IsNullOrWhiteSpace(name))
                    {
                        if (names.Length > 0) names.Append(" | ");
                        names.Append(name).Append(" [")
                            .Append(descendants[i].Current.ControlType.ProgrammaticName)
                            .Append("] ").Append(descendants[i].Current.BoundingRectangle);
                    }
                    if (name == "Could not read start on sign-in")
                        startupReadFailureFound = true;
                    if (name == "Windows did not return the current state. Reopen Settings and try again.")
                        startupReadFailureMessageFound = true;
                    if ((name == "Open at startup" || name == "\u8D77\u52D5\u6642\u306B\u958B\u304F") &&
                        descendants[i].Current.ControlType == ControlType.Button)
                    {
                        startupToggleFound = true;
                        startupToggle = descendants[i];
                    }
                    if (!startupToggleFound &&
                        (name == "Open at startup" || name == "\u8D77\u52D5\u6642\u306B\u958B\u304F"))
                    {
                        try
                        {
                            if (descendants[i].GetCurrentPattern(TogglePattern.Pattern) is TogglePattern)
                            {
                                startupToggleFound = true;
                                startupToggle = descendants[i];
                            }
                        }
                        catch (InvalidOperationException) { }
                    }
                    if ((name == "Open at startup" || name == "\u8D77\u52D5\u6642\u306B\u958B\u304F") &&
                        descendants[i].Current.ControlType == ControlType.Text)
                        startupLabel = descendants[i];
                    if ((name == "On" || name == "Off" || name == "\u30AA\u30F3" || name == "\u30AA\u30D5") &&
                        descendants[i].Current.ControlType == ControlType.Text)
                    {
                        startupStatusValueFound = true;
                        startupStatusValue = descendants[i];
                    }
                    if ((name == "Start OpenShazam every time Windows starts" ||
                        name == "Windows\u3092\u8D77\u52D5\u3059\u308B\u305F\u3073\u306BOpenShazam\u3092\u8D77\u52D5") &&
                        descendants[i].Current.ControlType == ControlType.Text)
                        startupDescription = descendants[i];
                    if (descendants[i].Current.ControlType == ControlType.ComboBox)
                    {
                        if (name == "Theme" || name == "\u30C6\u30FC\u30DE")
                        {
                            appearanceSelectorFound = true;
                            appearanceSelector = descendants[i];
                        }
                        if (name == "Language" || name == "\u8A00\u8A9E")
                        {
                            languageSelectorFound = true;
                            languageSelector = descendants[i];
                        }
                    }
                    if (name == "Automatic updates" || name == "\u81EA\u52D5\u66F4\u65B0")
                    {
                        try
                        {
                            if (descendants[i].GetCurrentPattern(TogglePattern.Pattern) is TogglePattern)
                            {
                                automaticUpdateToggleFound = true;
                                automaticUpdateToggle = descendants[i];
                            }
                        }
                        catch (InvalidOperationException) { }
                    }
                    if (name == "Check for updates" &&
                        descendants[i].Current.ControlType == ControlType.Button)
                    {
                        updateActionFound = true;
                        updateActionButton = descendants[i];
                    }
                    if (name == "Theme" || name == "\u30C6\u30FC\u30DE")
                        appearanceLabelFound = true;
                    if ((name == "Choose the app theme to display" ||
                        name == "\u8868\u793A\u3059\u308B\u30A2\u30D7\u30EA\u306E\u30C6\u30FC\u30DE\u3092\u9078\u629E\u3057\u307E\u3059") &&
                        descendants[i].Current.ControlType == ControlType.Text)
                        appearanceDescription = descendants[i];
                    if ((name == "Choose the display language." ||
                        name == "\u8868\u793A\u8A00\u8A9E\u3092\u9078\u629E\u3057\u307E\u3059") &&
                        descendants[i].Current.ControlType == ControlType.Text)
                        languageDescription = descendants[i];
                }
                if ((!startupToggleFound &&
                        (!startupReadFailureFound || !startupReadFailureMessageFound)) ||
                    startupLabel == null || startupDescription == null ||
                    appearanceDescription == null || languageDescription == null ||
                    !appearanceSelectorFound || !languageSelectorFound ||
                    !appearanceLabelFound || !updateActionFound || !automaticUpdateToggleFound)
                    throw new InvalidOperationException(
                        "Settings should expose wrapped startup/theme/language descriptions, both named selectors, the automatic-update toggle, a startup label and either a right-side toggle or the explicit startup-read error, plus the update check action. " +
                        "Descendant count=" + descendants.Count + "; names=" + names);

                stage = "verify Settings labels and controls are aligned in separate columns";
                var startupLabelRect = startupLabel.Current.BoundingRectangle;
                var startupDescriptionRect = startupDescription.Current.BoundingRectangle;
                var appearanceDescriptionRect = appearanceDescription.Current.BoundingRectangle;
                var appearanceSelectorRect = appearanceSelector.Current.BoundingRectangle;
                double startupStatusLeft = 0.0;
                double startupStatusRight = 0.0;
                double startupStatusTop = 0.0;
                double startupStatusBottom = 0.0;
                if (startupStatusValueFound)
                {
                    var startupStatusRect = startupStatusValue.Current.BoundingRectangle;
                    startupStatusLeft = startupStatusRect.Left;
                    startupStatusRight = startupStatusRect.Right;
                    startupStatusTop = startupStatusRect.Top;
                    startupStatusBottom = startupStatusRect.Bottom;
                }
                if (startupLabelRect.Right <= startupLabelRect.Left ||
                    startupLabelRect.Bottom <= startupLabelRect.Top ||
                    startupDescriptionRect.Right <= startupDescriptionRect.Left ||
                    startupDescriptionRect.Bottom <= startupDescriptionRect.Top ||
                    appearanceDescriptionRect.Right <= appearanceDescriptionRect.Left ||
                    appearanceDescriptionRect.Bottom <= appearanceDescriptionRect.Top ||
                    appearanceSelectorRect.Right <= appearanceSelectorRect.Left ||
                    appearanceSelectorRect.Bottom <= appearanceSelectorRect.Top ||
                    (startupToggleFound &&
                        (!startupStatusValueFound ||
                         startupStatusRight <= startupStatusLeft ||
                         startupStatusBottom <= startupStatusTop ||
                         startupLabelRect.Left >= startupStatusLeft ||
                         Math.Abs(startupStatusLeft - (appearanceSelectorRect.Right - 94.0)) > 24.0)))
                    throw new InvalidOperationException(
                        "Settings controls should be right-aligned while labels remain left-aligned. " +
                        "Startup label=" + startupLabelRect + "; startup status=" + startupStatusLeft + "," +
                        startupStatusTop + "," + (startupStatusRight - startupStatusLeft) + "," +
                        (startupStatusBottom - startupStatusTop) +
                        "; appearance selector=" + appearanceSelectorRect +
                        "; controls=" + names);
                if (startupToggleFound)
                {
                    alignmentSummary = "startupStatusValueLeft=" + startupStatusLeft +
                        "; expectedStartupStatusLeft=" + (appearanceSelectorRect.Right - 94.0) +
                        "; appearanceControlRight=" + appearanceSelectorRect.Right +
                        "; difference=" + Math.Abs(startupStatusLeft - (appearanceSelectorRect.Right - 94.0)) +
                        "; startupToggleBoundingRectangle=" + startupToggle.Current.BoundingRectangle;
                }
                else
                {
                    alignmentSummary = "startupReadFailureShown=true; appearanceControlRight=" +
                        appearanceSelectorRect.Right;
                }

                stage = "verify the appearance selector options";
                var expandCollapse = (ExpandCollapsePattern)appearanceSelector.GetCurrentPattern(
                    ExpandCollapsePattern.Pattern);
                expandCollapse.Expand();
                var dropdownDeadline = DateTime.UtcNow.AddMilliseconds(400);
                while (DateTime.UtcNow < dropdownDeadline)
                {
                    Message dropdownMessage;
                    while (PeekMessageW(out dropdownMessage, IntPtr.Zero, 0, 0, 1))
                    {
                        TranslateMessage(ref dropdownMessage);
                        DispatchMessageW(ref dropdownMessage);
                    }
                    Thread.Sleep(10);
                }
                if (expandCollapse.Current.ExpandCollapseState != ExpandCollapseState.Expanded)
                    throw new InvalidOperationException(
                        "Appearance selector did not enter the expanded UI Automation state.");
                expandCollapse.Collapse();
                var themeSelection = ((SelectionPattern)appearanceSelector.GetCurrentPattern(
                    SelectionPattern.Pattern)).Current.GetSelection();
                if (themeSelection.Length != 1 || themeSelection[0].Current.Name != "Dark")
                    throw new InvalidOperationException(
                        "The explicitly named Theme selector did not retain the requested Dark value.");
                appearanceDropdownSummary = "themeSelector=" + appearanceSelectorRect.Width +
                    "px; expandsAndCollapses=true; selected=Dark";

                stage = "verify the separately named language selector";
                var languageExpandCollapse = (ExpandCollapsePattern)languageSelector.GetCurrentPattern(
                    ExpandCollapsePattern.Pattern);
                languageExpandCollapse.Expand();
                var languageDropdownDeadline = DateTime.UtcNow.AddMilliseconds(400);
                while (DateTime.UtcNow < languageDropdownDeadline)
                {
                    Message languageMessage;
                    while (PeekMessageW(out languageMessage, IntPtr.Zero, 0, 0, 1))
                    {
                        TranslateMessage(ref languageMessage);
                        DispatchMessageW(ref languageMessage);
                    }
                    Thread.Sleep(10);
                }
                if (languageExpandCollapse.Current.ExpandCollapseState != ExpandCollapseState.Expanded)
                    throw new InvalidOperationException(
                        "Language selector did not enter the expanded UI Automation state.");
                languageExpandCollapse.Collapse();
                var languageSelection = ((SelectionPattern)languageSelector.GetCurrentPattern(
                    SelectionPattern.Pattern)).Current.GetSelection();
                if (languageSelection.Length != 1 || languageSelection[0].Current.Name != "English")
                    throw new InvalidOperationException(
                        "The separately named Language selector did not retain the requested English value.");
                appearanceDropdownSummary += "; languageSelector=" +
                    languageSelector.Current.BoundingRectangle.Width +
                    "px; expandsAndCollapses=true; selected=English";

                stage = "verify automatic updates default to enabled";
                var automaticUpdatePattern = (TogglePattern)automaticUpdateToggle.GetCurrentPattern(
                    TogglePattern.Pattern);
                if (automaticUpdatePattern.Current.ToggleState != ToggleState.On)
                    throw new InvalidOperationException(
                        "Automatic updates should default to On in the Settings host.");
                appearanceDropdownSummary += "; autoUpdate=On";

                stage = "refresh the update check action after selector interactions";
                updateActionButton = hostRoot.FindFirst(
                    TreeScope.Descendants,
                    new AndCondition(
                        new PropertyCondition(AutomationElement.NameProperty, "Check for updates"),
                        new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Button)));
                if (updateActionButton == null)
                    throw new InvalidOperationException(
                        "The update check action disappeared from the Settings accessibility tree.");
                stage = "scroll the update check action into view";
                var updateActionRect = updateActionButton.Current.BoundingRectangle;
                int scrollPatternsFound = 0;
                for (int attempt = 0; attempt < 8 &&
                    (updateActionButton.Current.IsOffscreen ||
                     updateActionRect.Right <= updateActionRect.Left ||
                     updateActionRect.Bottom <= updateActionRect.Top); attempt++)
                {
                    var scrollableElements = hostRoot.FindAll(
                        TreeScope.Descendants, Condition.TrueCondition);
                    for (int i = 0; i < scrollableElements.Count; i++)
                    {
                        try
                        {
                            var scroll = scrollableElements[i].GetCurrentPattern(
                                ScrollPattern.Pattern) as ScrollPattern;
                            if (scroll != null && scroll.Current.VerticallyScrollable)
                            {
                                scrollPatternsFound++;
                                scroll.Scroll(ScrollAmount.NoAmount, ScrollAmount.LargeIncrement);
                            }
                        }
                        catch (InvalidOperationException) { }
                        catch (ElementNotAvailableException) { }
                    }
                    var scrollPumpDeadline = DateTime.UtcNow.AddMilliseconds(100);
                    while (DateTime.UtcNow < scrollPumpDeadline)
                    {
                        Message updateScrollMessage;
                        while (PeekMessageW(out updateScrollMessage, IntPtr.Zero, 0, 0, 1))
                        {
                            TranslateMessage(ref updateScrollMessage);
                            DispatchMessageW(ref updateScrollMessage);
                        }
                        Thread.Sleep(10);
                    }
                    updateActionRect = updateActionButton.Current.BoundingRectangle;
                }
                if (updateActionRect.Right <= updateActionRect.Left ||
                    updateActionRect.Bottom <= updateActionRect.Top ||
                    updateActionButton.Current.IsOffscreen ||
                    Math.Abs(updateActionRect.Right - appearanceSelectorRect.Right) > 24.0)
                    throw new InvalidOperationException(
                        "The update check action should be visible and right-aligned with the theme selector. " +
                        "Update action=" + updateActionRect + "; theme selector=" + appearanceSelectorRect +
                        "; verticalScrollPatterns=" + scrollPatternsFound);
                alignmentSummary += "; updateControlRight=" + updateActionRect.Right;

                stage = "verify rendered WinUI island pixels";
                int width = islandRect.Right - islandRect.Left;
                int height = islandRect.Bottom - islandRect.Top;
                int sampledNonWhitePixels = 0;
                int sampledDarkPixels = 0;
                int sampledPixels = 0;
                bool pixelsCaptured;
                using (var bitmap = new Bitmap(width, height, PixelFormat.Format32bppArgb))
                using (var graphics = Graphics.FromImage(bitmap))
                {
                    graphics.Clear(Color.White);
                    IntPtr dc = graphics.GetHdc();
                    try { pixelsCaptured = PrintWindow(islandWindow, dc, 2); }
                    finally { graphics.ReleaseHdc(dc); }
                    if (pixelsCaptured)
                    {
                        for (int y = 0; y < height; y += 2)
                            for (int x = 0; x < width; x += 2)
                            {
                                Color color = bitmap.GetPixel(x, y);
                                sampledPixels++;
                                if (color.R < 245 || color.G < 245 || color.B < 245)
                                    sampledNonWhitePixels++;
                                if (color.R < 128 && color.G < 128 && color.B < 128)
                                    sampledDarkPixels++;
                            }
                    }
                }
                pixelSummary = "PrintWindow=" + pixelsCaptured +
                    "; sampledNonWhitePixels=" + sampledNonWhitePixels +
                    "; darkSurfaceRatio=" + (sampledPixels == 0 ? 0.0 :
                        (double)sampledDarkPixels / sampledPixels).ToString("P1");
                if (!pixelsCaptured || sampledNonWhitePixels < 100)
                    throw new InvalidOperationException(
                        "WinUI controls are present in UI Automation but the island rendered a blank white surface. " +
                        pixelSummary);
                if (sampledDarkPixels < sampledPixels / 2)
                    throw new InvalidOperationException(
                        "The explicitly selected dark theme did not render a predominantly dark WinUI surface. " +
                        pixelSummary);

                stage = "verify Settings History displays every supplied row";
                SettingsHistoryDiagnostics historyDiagnostics;
                getHistoryDiagnostics(out historyDiagnostics);
                if (historyDiagnostics.SelectedPage != 0 || historyDiagnostics.HistoryVisible != 0)
                    throw new InvalidOperationException(
                        "The gear must open the Settings destination. " +
                        "page=" + historyDiagnostics.SelectedPage +
                        "; historyVisible=" + historyDiagnostics.HistoryVisible);
                AutomationElement historyNavigation = hostRoot.FindFirst(
                    TreeScope.Descendants,
                    new AndCondition(
                        new PropertyCondition(AutomationElement.NameProperty, "History"),
                        new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.ListItem)));
                if (historyNavigation == null)
                    throw new InvalidOperationException(
                        "The History navigation item was not exposed to UI Automation.");
                var historySelection = (SelectionItemPattern)historyNavigation.GetCurrentPattern(
                    SelectionItemPattern.Pattern);
                historySelection.Select();
                var historyPageDeadline = DateTime.UtcNow.AddMilliseconds(500);
                while (DateTime.UtcNow < historyPageDeadline)
                {
                    Message historyMessage;
                    while (PeekMessageW(out historyMessage, IntPtr.Zero, 0, 0, 1))
                    {
                        TranslateMessage(ref historyMessage);
                        DispatchMessageW(ref historyMessage);
                    }
                    Thread.Sleep(10);
                }
                getHistoryDiagnostics(out historyDiagnostics);
                if (historyDiagnostics.SnapshotCount.ToUInt64() != (ulong)settingsHistoryCount ||
                    historyDiagnostics.RenderedCount.ToUInt64() != (ulong)settingsHistoryCount ||
                    historyDiagnostics.SelectedPage != 1 ||
                    historyDiagnostics.HistoryVisible != 1 ||
                    historyDiagnostics.RefreshError != 0 ||
                    historyDiagnostics.HistoryViewerWidth <= 0.0 ||
                    historyDiagnostics.HistoryViewerHeight <= 0.0 ||
                    historyDiagnostics.HistoryItemsWidth <= 0.0 ||
                    historyDiagnostics.HistoryItemsHeight <= historyDiagnostics.HistoryViewerHeight)
                    throw new InvalidOperationException(
                        "The Settings History page should materialize every supplied row in its scrollable viewport. " +
                        "expected=" + settingsHistoryCount +
                        "; snapshot=" + historyDiagnostics.SnapshotCount +
                        "; rendered=" + historyDiagnostics.RenderedCount +
                        "; page=" + historyDiagnostics.SelectedPage +
                        "; visible=" + historyDiagnostics.HistoryVisible +
                        "; refreshError=0x" + historyDiagnostics.RefreshError.ToString("X8") +
                        "; viewport=" + historyDiagnostics.HistoryViewerWidth + "x" +
                            historyDiagnostics.HistoryViewerHeight +
                        "; content=" + historyDiagnostics.HistoryItemsWidth + "x" +
                            historyDiagnostics.HistoryItemsHeight);
                historySummary = "settingsHistoryRows=" + historyDiagnostics.RenderedCount +
                    "; historyContentHeight=" + historyDiagnostics.HistoryItemsHeight +
                    "; popupLimit=40";

                stage = "verify visible re-show returns to Settings and preserves maximized state";
                ShowWindow(settingsWindow, 3); // SW_SHOWMAXIMIZED
                var maximizeDeadline = DateTime.UtcNow.AddMilliseconds(250);
                while (DateTime.UtcNow < maximizeDeadline)
                {
                    Message maximizeMessage;
                    while (PeekMessageW(out maximizeMessage, IntPtr.Zero, 0, 0, 1))
                    {
                        TranslateMessage(ref maximizeMessage);
                        DispatchMessageW(ref maximizeMessage);
                    }
                    Thread.Sleep(10);
                }
                if (!IsZoomed(settingsWindow))
                    throw new InvalidOperationException("Settings did not enter maximized state.");
                hr = show(owner, 1, 0x03, 0x53, 2, "0.1.1"); // Light theme.
                if (hr < 0 || captionButtonsTransparent() == 0 || !IsZoomed(settingsWindow))
                    throw new InvalidOperationException(
                        "A visible re-show should keep Settings maximized and caption buttons transparent in Light. " +
                        "HRESULT=0x" + hr.ToString("X8"));
                getHistoryDiagnostics(out historyDiagnostics);
                if (historyDiagnostics.SelectedPage != 0 || historyDiagnostics.HistoryVisible != 0)
                    throw new InvalidOperationException(
                        "The gear should return a visible Settings host to the Settings page.");
                settingsWindowSummary += "; captionTransparent=light; visibleReshowMaximized=true; page=Settings";

                stage = "verify close and reopen preserves maximized state and Settings page";
                SendMessage(settingsWindow, 0x0010, IntPtr.Zero, IntPtr.Zero); // WM_CLOSE
                ShowWindow(owner, 5); // SW_SHOW
                hr = show(owner, 2, 0x03, 0x53, 2, "0.1.1"); // Dark theme.
                if (hr < 0)
                    throw new InvalidOperationException("Could not reopen Settings: 0x" + hr.ToString("X8"));
                var reopenDeadline = DateTime.UtcNow.AddMilliseconds(1500);
                while (DateTime.UtcNow < reopenDeadline)
                {
                    Message reopenMessage;
                    while (PeekMessageW(out reopenMessage, IntPtr.Zero, 0, 0, 1))
                    {
                        TranslateMessage(ref reopenMessage);
                        DispatchMessageW(ref reopenMessage);
                    }
                    Thread.Sleep(10);
                }
                if (!IsWindowVisible(settingsWindow) || IsWindowVisible(owner) || !IsZoomed(settingsWindow))
                    throw new InvalidOperationException(
                        "Close/reopen should restore maximization and hide the popup at reveal.");
                getHistoryDiagnostics(out historyDiagnostics);
                if (historyDiagnostics.SelectedPage != 0 || historyDiagnostics.HistoryVisible != 0 ||
                    captionButtonsTransparent() == 0)
                    throw new InvalidOperationException(
                        "Reopened Settings should select Settings and retain transparent caption buttons.");
                settingsWindowSummary += "; closeReopenMaximized=true; page=Settings; cloakFallbackOrRenderCleared=true";

                stage = "verify closing Settings restores owner activation";
                ShowWindow(owner, 5); // Make the owner a valid activation target.
                SendMessage(settingsWindow, 0x0010, IntPtr.Zero, IntPtr.Zero); // WM_CLOSE
                if (IsWindowVisible(settingsWindow))
                    throw new InvalidOperationException("Settings remained visible after WM_CLOSE.");
                IntPtr activeWindow = GetActiveWindow();
                if (activeWindow != owner)
                    throw new InvalidOperationException(
                        "Closing Settings should restore activation to its visible owner. " +
                        "owner=" + owner + "; activeWindow=" + activeWindow);
                closeActivationSummary = "closeRestoredOwnerActivation=true";
                stage = "shutdown XAML host";
            }
            catch (Exception exception)
            {
                error = stage + ": " + exception;
            }
            finally
            {
                try { if (shutdownSettings != null) shutdownSettings(); } catch { }
                try { if (owner != IntPtr.Zero) DestroyWindow(owner); } catch { }
                try { if (bootstrapInitialized && shutdownBootstrap != null) shutdownBootstrap(); } catch { }
                if (settingsHost != IntPtr.Zero) FreeLibrary(settingsHost);
                if (bootstrap != IntPtr.Zero) FreeLibrary(bootstrap);
                if (uiSettings != IntPtr.Zero) Marshal.Release(uiSettings);
                if (compositor != IntPtr.Zero) Marshal.Release(compositor);
                if (queue != IntPtr.Zero) Marshal.Release(queue);
                if (comInitialized) CoUninitialize();
            }
        });

        thread.IsBackground = true;
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        if (!thread.Join(TimeSpan.FromSeconds(60)))
        {
            // UI Automation can block inside a provider call. Do not let this
            // smoke test hang CI forever; the isolated desktop and native
            // resources are reclaimed when the test process exits.
            return "Timed out after 60 seconds while running the Settings UI smoke test; " +
                "last observed stage=" + stage + ".";
        }
        if (desktop != IntPtr.Zero) CloseDesktop(desktop);
        return error ?? "Composition + WinUI Settings host initialized and shut down successfully; " +
            minimumSizeSummary + "; " + dpiChangeSummary + "; " + alignmentSummary + "; " + appearanceDropdownSummary +
            "; " + historySummary + "; " + settingsWindowSummary +
            "; " + pixelSummary + "; " + closeActivationSummary;
    }

    private static IntPtr Activate(string className)
    {
        IntPtr hstring;
        int hr = WindowsCreateString(className, (uint)className.Length, out hstring);
        if (hr < 0) Marshal.ThrowExceptionForHR(hr);
        try
        {
            IntPtr instance;
            hr = RoActivateInstance(hstring, out instance);
            if (hr < 0) Marshal.ThrowExceptionForHR(hr);
            return instance;
        }
        finally
        {
            WindowsDeleteString(hstring);
        }
    }
}

public static class OpenShazamSettingsHostSmokeProgram
{
    [STAThread]
    public static int Main(string[] args)
    {
        if (args == null || args.Length != 3) return 2;
        string result;
        try
        {
            result = OpenShazamSettingsHostSmoke.Run(
                args[0], String.Equals(args[1], "true", StringComparison.OrdinalIgnoreCase));
        }
        catch (Exception exception)
        {
            result = exception.ToString();
        }
        try { System.IO.File.WriteAllText(args[2], result, Encoding.UTF8); }
        catch { return 3; }
        return result.StartsWith("Composition + WinUI Settings host initialized", StringComparison.Ordinal)
            ? 0 : 1;
    }
}
'@

$uiaClientAssembly = [Reflection.Assembly]::LoadWithPartialName('UIAutomationClient')
$uiaTypesAssembly = [Reflection.Assembly]::LoadWithPartialName('UIAutomationTypes')
$drawingAssembly = [Reflection.Assembly]::LoadWithPartialName('System.Drawing')
$windowsBaseAssembly = [Reflection.Assembly]::LoadWithPartialName('WindowsBase')
$threadingAssembly = [System.Threading.Thread].Assembly.Location
if (-not $uiaClientAssembly -or -not $uiaTypesAssembly -or -not $drawingAssembly -or -not $windowsBaseAssembly -or -not $threadingAssembly) {
    throw 'Windows UI Automation, System.Drawing, and threading assemblies are required for the Settings smoke test.'
}
$uiaClient = $uiaClientAssembly.Location
$uiaTypes = $uiaTypesAssembly.Location
$drawing = $drawingAssembly.Location
$windowsBase = $windowsBaseAssembly.Location
$smokeExecutable = Join-Path $dist ('OpenShazamSettingsHostSmoke-' + [guid]::NewGuid().ToString('N') + '.exe')
$summaryPath = Join-Path $env:TEMP ('OpenShazamSettingsHostSmoke-' + [guid]::NewGuid().ToString('N') + '.txt')
$smokeProcess = $null
try {
    Add-Type -TypeDefinition $source -Language CSharp -ReferencedAssemblies @(
        $uiaClient, $uiaTypes, $drawing, $windowsBase, $threadingAssembly
    ) -OutputAssembly $smokeExecutable -OutputType WindowsApplication

    # Run from dist so this native WinUI process resolves the same app-local
    # resources.pri, framework runtime, and side-by-side binaries as the app.
    $startInfo = New-Object System.Diagnostics.ProcessStartInfo
    $startInfo.FileName = $smokeExecutable
    $desktopArgument = if ($UseCurrentDesktop.IsPresent) { 'true' } else { 'false' }
    $startInfo.Arguments = '"' + $dist + '" ' + $desktopArgument + ' "' + $summaryPath + '"'
    $startInfo.WorkingDirectory = $dist
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    $startInfo.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
    $smokeProcess = [System.Diagnostics.Process]::Start($startInfo)
    if (-not $smokeProcess.WaitForExit(70000)) {
        $smokeProcess.Kill()
        $smokeProcess.WaitForExit()
        throw 'The WinUI Settings smoke runner exceeded its 70 second process bound.'
    }
    $result = if (Test-Path -LiteralPath $summaryPath -PathType Leaf) {
        [IO.File]::ReadAllText($summaryPath)
    }
    else {
        'The WinUI Settings smoke runner exited without writing its result.'
    }
    if ($smokeProcess.ExitCode -ne 0 -or
        $result -notlike 'Composition + WinUI Settings host initialized*') {
        throw $result
    }
    Write-Host $result
}
finally {
    if ($smokeProcess) { $smokeProcess.Dispose() }
    Remove-Item -LiteralPath $smokeExecutable -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $summaryPath -Force -ErrorAction SilentlyContinue
}
