using System.Globalization;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record DisplaySettings(int Size, int Phrases, bool Bold, bool Times, int Theme,
        bool Pinned, int Threshold, int Pause, int Block);
    private sealed record Setup(DisplaySettings Preferences, DisplaySettings Defaults, string[] Codes, string? Warning, bool RepairSettings);
    private sealed record Device(string Id, string Label, bool Output);
    private sealed record Sources(Device[] Devices, string[] Languages, string? Warning);
    private sealed record SpeechFile(string Path, long Bytes);
    private sealed record Cue(long Start, long End, string Text);
    private sealed record Input(string Status, bool Stopping, bool Cancelled, bool Closed, int Queued,
        int Skipped, int Gaps, double Level, string Interim);
    private sealed record Reading(Input? Live, long Elapsed, int First, Cue[]? Added, int Count,
        bool Dirty, string? Notice, string? Error, bool Interrupted);

    private readonly DispatcherTimer _captureTimer = new() { Interval = TimeSpan.FromMilliseconds(160) };
    private readonly List<Cue> _cues = [];
    private readonly TextBlock _status = Label("Input off");
    private readonly TextBlock _inputInfo = RustyUi.Cell("Opening local settings…", muted: true);
    private readonly TextBlock _signal = Note("");
    private readonly TextBlock _interimHint = Note("Italic text is provisional.");
    private readonly TextBlock _elapsed = RustyUi.Cell("", numeric: true);
    private readonly TextBlock _completedCount = RustyUi.Cell("", numeric: true);
    private readonly TextBlock _queuedCount = RustyUi.Cell("", numeric: true);
    private readonly TextBlock _skippedCount = RustyUi.Cell("", numeric: true);
    private readonly ProgressBar _meter = new() { Maximum = 80 };
    private readonly StackPanel _listening = new() { Spacing = 5, Visibility = Visibility.Collapsed };
    private readonly ContentControl _devicesPanel = Host();
    private readonly ContentControl _recognitionPanel = Host();
    private readonly ContentControl _exportPanel = Host();
    private readonly ContentControl _startPanel = Host();
    private readonly ContentControl _clearPanel = Host();
    private readonly ContentControl _latestPanel = Host();
    private readonly ComboBox _kind = Choice("Audio source", "Microphone", "System output");
    private readonly ComboBox _device = Choice("Active audio device");
    private readonly TextBlock _deviceHint = Note("");
    private readonly TextBlock _engineName = Note("No Windows speech language selected");
    private readonly ComboBox _engine = Choice("Recognition engine", "Windows speech", "whisper.cpp");
    private readonly ComboBox _windowsLanguage = Choice("Installed desktop recognizer");
    private readonly ComboBox _spoken = Choice("Spoken language");
    private readonly TextBlock _cliPath = Note("No program chosen");
    private readonly TextBlock _modelPath = Note("No model chosen");
    private readonly CheckBox _translate = new() { Content = "Translate speech to English" };
    private readonly Slider _threshold = Scale(-65, -20, -46);
    private readonly Slider _pause = Scale(240, 1100, 460, 20);
    private readonly Slider _block = Scale(2, 15, 5);
    private readonly TextBlock _languageHint = Note("Refresh languages to list installed Microsoft desktop recognizers. No model download is required.");
    private Button? _stopInput, _cancelInput;
    private Device[]? _devices;
    private Device[] _choices = [];
    private string[] _codes = [];
    private SpeechFile? _executable, _model;
    private string? _pendingCommand;
    private string _inputLabel = "";
    private Input? _live;
    private DisplaySettings? _savedSettings, _defaultSettings;
    private bool _ready, _captionsBusy, _polling, _interrupted, _unexported, _repairSettings;
    private int _captionPage, _first;
    private long _duration;
    private bool Running => _live != null;
    private Device? SelectedDevice => _device.SelectedIndex >= 0 && _device.SelectedIndex < _choices.Length
        ? _choices[_device.SelectedIndex] : null;

    private static ContentControl Host() => new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };

    private static TextBlock Note(string text)
    {
        var block = Caption(text);
        block.TextWrapping = TextWrapping.Wrap;
        block.TextTrimming = TextTrimming.None;
        return block;
    }

    private static StackPanel Column(params UIElement[] items)
    {
        var panel = new StackPanel { Spacing = 10 };
        foreach (var item in items) panel.Children.Add(item);
        return panel;
    }

    private static ComboBox Choice(string name, params string[] values)
    {
        var field = new ComboBox { Header = name, HorizontalAlignment = HorizontalAlignment.Stretch };
        AutomationProperties.SetName(field, name);
        field.SelectionChanged += (_, _) => ToolTipService.SetToolTip(field, field.SelectedItem);
        if (values.Length != 0)
        {
            field.ItemsSource = values;
            field.SelectedIndex = 0;
        }
        return field;
    }

    private static string Clock(long milliseconds) =>
        $"{milliseconds / 3600000:00}:{milliseconds / 60000 % 60:00}:{milliseconds / 1000 % 60:00}";

    private async Task<T> CaptionsAsync<T>(object request) where T : class =>
        (await CallAsync(request)).Deserialize<T>(JsonSerializerOptions.Web)
            ?? throw new InvalidDataException("No response from Captions.");

    private Button GoButton(string name, int index) =>
        ActionButton(name, () => { GoTo(index); return Task.CompletedTask; });

    private Button IdleButton(string name, Func<Task> work, bool primary = false) =>
        ActionButton(name, () => WhileStoppedAsync(work), primary);

    private void BuildPages()
    {
        _stopInput = ActionButton("Stop", () => PollAsync("stop"), true);
        _cancelInput = ActionButton("Cancel pending", CancelPendingAsync);
        ToolTipService.SetToolTip(_stopInput, "Close input and process queued speech (Ctrl+Space)");
        ToolTipService.SetToolTip(_cancelInput, "Discard unfinished blocks, keeping completed captions");
        _stopInput.Visibility = _cancelInput.Visibility = Visibility.Collapsed;
        AutomationProperties.SetName(_meter, "Audio peak level");
        var readings = RustyUi.Pair(
            RustyUi.Cells((Row(Caption("Time"), new Grid(), _elapsed), 1.1),
                (Row(Caption("Captions"), new Grid(), _completedCount), 1)),
            RustyUi.Cells((Row(Caption("Pending"), new Grid(), _queuedCount), .92),
                (Row(Caption("No words"), new Grid(), _skippedCount), 1)), 492, 1.1);
        _signal.VerticalAlignment = VerticalAlignment.Center;
        _listening.Children.Add(_meter);
        _listening.Children.Add(RustyUi.Pair(_signal, readings, 810, .62));
        var strip = RustyUi.Inset(Column(Row(_status, _inputInfo, RustyUi.Toolbar(_stopInput, _cancelInput)), _listening));
        int next = 0;
        void Page(string name, string glyph, FrameworkElement content, UIElement? actions = null)
        {
            int index = next++;
            var page = new Grid { RowSpacing = 12 };
            page.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            page.RowDefinitions.Add(new RowDefinition());
            var scroll = content as ScrollViewer ?? new ScrollViewer { Content = content };
            Grid.SetRow(scroll, 1);
            page.Children.Add(scroll);
            AddPage(name, glyph, page, async () =>
            {
                _captionPage = index;
                if (strip.Parent is Panel previous) previous.Children.Remove(strip);
                page.Children.Add(strip);
                if (!_ready && !_captionsBusy) await InitializeCaptionsAsync();
                if (_captionPage == 2) FollowHistory();
            }, actions);
        }

        Page("Live", "\uE720", LivePage(), FloatButton());
        Page("Speech", "\uE8D2", SpeechPage(), GoButton("Back to live", 0));
        _clearPanel.Content = IdleButton("Clear history", ClearHistoryAsync);
        Page("History", "\uE81C", HistoryPage(), _clearPanel);
        Page("Appearance", "\uE790", AppearancePage(), FloatButton());
        Page("Help & privacy", "\uE897", CaptionHelp(), GoButton("Back to live", 0));
        _captureTimer.Tick += async (_, _) => await GuardAsync(() => PollAsync("poll"));
        Root.ActualThemeChanged += (_, _) =>
        {
            if (_float?.Content is FrameworkElement content) content.RequestedTheme = Root.ActualTheme;
        };
        AddAccelerator(VirtualKey.Space, VirtualKeyModifiers.Control, async () =>
        {
            if (Running) await GuardAsync(() => PollAsync("stop"));
            else if (_captionPage == 0) await GuardAsync(() => WhileStoppedAsync(StartListeningAsync));
        });
        AddAccelerator(VirtualKey.L, VirtualKeyModifiers.Control, async () => await GuardAsync(ToggleFloatAsync));
        AddAccelerator(VirtualKey.C, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift,
            async () => await GuardAsync(CopyLatestAsync));
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () =>
        {
            GoTo(2);
            _query.Focus(FocusState.Keyboard);
        });
        AddAccelerator(VirtualKey.E, VirtualKeyModifiers.Control, async () =>
        {
            GoTo(2);
            await GuardAsync(() => WhileStoppedAsync(ExportAsync));
        });
        AddAccelerator(VirtualKey.F1, VirtualKeyModifiers.None, () => GoTo(4));
        CanClosePreviewAsync = async () =>
        {
            _float?.Close();
            if (Running)
            {
                await PollAsync("stop");
                Notify("Closing the input. Wait for queued speech or cancel pending audio, then close again.");
                return false;
            }
            if (_captionsBusy || _polling) return false;
            bool settingsChanged = _ready && _savedSettings != CurrentSettings;
            if (!_unexported && !settingsChanged) return true;
            return await ConfirmAsync("Discard unsaved changes?",
                (_unexported ? $"There are unexported captions in the {_cues.Count:N0}-phrase history. History is not automatically saved.\n" : "")
                + (settingsChanged ? "Display or detection settings have not been saved." : ""), "Discard and close");
        };
    }

    partial void OnPreviewClosed()
    {
        _captureTimer.Stop();
        _float?.Close();
    }

    private void UpdateControls()
    {
        bool idle = _ready && !_captionsBusy && !Running && !_interrupted;
        _devicesPanel.IsEnabled = _recognitionPanel.IsEnabled = idle;
        foreach (var restore in _restorePanels) restore.IsEnabled = idle;
        _clearPanel.IsEnabled = _exportPanel.IsEnabled = idle && _cues.Count > 0;
        _latestPanel.IsEnabled = _cues.Count > 0;
        if (!Running) UpdateStart();
        _devicesPanel.Visibility = ShowIf(!Running);
        _listening.Visibility = ShowIf(Running);
        _interimHint.Visibility = ShowIf(Running && _engine.SelectedIndex == 0);
        if (_stopInput != null) _stopInput.Visibility = ShowIf(_live is { Stopping: false });
        if (_cancelInput != null) _cancelInput.Visibility = ShowIf(_live is { Stopping: true, Cancelled: false });
        UpdateFloatingStatus();
    }

    private async Task InitializeCaptionsAsync()
    {
        _captionsBusy = true;
        UpdateControls();
        try
        {
            var setup = await CaptionsAsync<Setup>(new { op = "init" });
            _defaultSettings = setup.Defaults;
            _savedSettings = setup.Preferences;
            _repairSettings = setup.RepairSettings;
            _codes = setup.Codes;
            _spoken.ItemsSource = _codes.Select(LanguageName).ToArray();
            _spoken.SelectedIndex = 0;
            _ready = true;
            ApplySettings(setup.Preferences);
            _inputInfo.Text = "Choose a device and language. Nothing starts automatically.";
            if (setup.Warning != null) Notify(setup.Warning, InfoBarSeverity.Warning);
        }
        catch
        {
            _inputInfo.Text = "Could not load settings. Switch pages to retry.";
            throw;
        }
        finally
        {
            _captionsBusy = false;
            UpdateControls();
        }
    }

    private static string LanguageName(string code)
    {
        if (code == "auto") return "Detect automatically";
        if (code == "jw") return "Javanese · jw";
        if (code == "yue") return "Cantonese · yue";
        try { return $"{CultureInfo.GetCultureInfo(code).DisplayName} · {code}"; }
        catch (CultureNotFoundException) { return code; }
    }

    private async Task WhileStoppedAsync(Func<Task> work)
    {
        if (!_ready || _captionsBusy) return;
        if (_interrupted) throw new InvalidOperationException("Copy the received text and reopen Captions.");
        if (Running) throw new InvalidOperationException("Stop listening and finish recognition first.");
        _captionsBusy = true;
        UpdateControls();
        try { await work(); }
        finally
        {
            _captionsBusy = false;
            UpdateControls();
        }
    }

    private FrameworkElement LivePage()
    {
        _kind.SelectionChanged += (_, _) => RefreshSourceChoices(null);
        _device.SelectionChanged += (_, _) =>
        {
            ToolTipService.SetToolTip(_device, SelectedDevice is { } device ? $"{device.Label}\n{device.Id}" : null);
            UpdateStart();
        };
        _startPanel.Content = IdleButton("Start listening", StartListeningAsync, true);
        _latestPanel.Content = ActionButton("Copy latest", CopyLatestAsync);
        ToolTipService.SetToolTip(_startPanel, "Review the selected source and start (Ctrl+Space)");
        ToolTipService.SetToolTip(_latestPanel, "Copy the latest completed phrase (Ctrl+Shift+C)");
        var source = Card(Column(RustyUi.Pair(_kind, _device, 380, .58),
            IdleButton("Refresh devices", () => RefreshSourcesAsync(true)), _deviceHint));
        var speech = Card(Column(Heading("Speech recognition"), _engineName,
            RustyUi.Toolbar(_startPanel, GoButton("Speech settings", 1)),
            Note("Ctrl+Space starts from Live or stops input from any page.")));
        _devicesPanel.Content = RustyUi.Pair(source, speech, 705, 1.33);
        RefreshSourceChoices(null);
        _interimHint.Margin = new Thickness(4, 8, 0, 0);
        var tools = Column(_devicesPanel, RustyUi.Toolbar(_latestPanel, GoButton("History", 2),
            GoButton("Appearance", 3), _interimHint));
        var content = Column(tools, _liveView.Panel);
        var scroll = new ScrollViewer { Content = content };
        void ResizeView() => _liveView.Panel.Height = Math.Max(156, scroll.ActualHeight - tools.ActualHeight - content.Spacing);
        tools.SizeChanged += (_, _) => ResizeView();
        scroll.SizeChanged += (_, _) => ResizeView();
        return scroll;
    }

    private void UpdateStart()
    {
        bool whisper = _engine.SelectedIndex == 1;
        bool configured = whisper
            ? _executable != null && _model != null && _spoken.SelectedIndex >= 0
            : _windowsLanguage.SelectedIndex >= 0;
        _startPanel.IsEnabled = configured && SelectedDevice != null;
        _engineName.Text = !whisper ? EngineName : configured
            ? $"{EngineName} · {_spoken.SelectedItem}" : "Choose a trusted CLI, model and language in Speech.";
        ToolTipService.SetToolTip(_engineName, _engineName.Text);
    }

    private void RefreshSourceChoices(string? selected)
    {
        bool output = _kind.SelectedIndex == 1;
        _choices = _devices?.Where(d => d.Output == output).ToArray() ?? [];
        _device.ItemsSource = _choices.Select(d => d.Label).ToArray();
        _device.SelectedIndex = Array.FindIndex(_choices, d => d.Id == selected);
        _device.IsEnabled = _choices.Length != 0;
        _device.PlaceholderText = _devices == null ? "Refresh devices first"
            : _choices.Length == 0 ? "No devices found" : "Choose a device";
        _deviceHint.Text = (_devices == null ? "Refresh to list devices and speech languages. "
            : _choices.Length == 0 ? "No active device of this type. Reconnect and refresh. " : "")
            + (output ? "Loopback includes all audio on this output, including calls and alerts. Obtain permission first."
                      : "People near the selected microphone may be heard. Obtain permission before listening.");
        UpdateStart();
    }

    private async Task RefreshSourcesAsync(bool devices)
    {
        if (devices && !await ConfirmCaptionAsync("List active devices and languages?",
            "Read the names of your active microphones, playback devices and installed Microsoft speech recognizers. This does not start an audio stream or change Windows settings.", "List devices")) return;
        string? previous = SelectedDevice?.Id;
        string? language = _windowsLanguage.SelectedItem as string;
        _status.Text = devices ? "Checking devices…" : "Checking languages…";
        try
        {
            var sources = await CaptionsAsync<Sources>(new { op = "refresh", consent = true, devices });
            if (devices)
            {
                _devices = sources.Devices;
                RefreshSourceChoices(previous);
            }
            _windowsLanguage.ItemsSource = sources.Languages;
            _windowsLanguage.PlaceholderText = sources.Languages.Length == 0 ? "No recognizers found" : "Choose a language";
            _windowsLanguage.SelectedIndex = sources.Languages.Length == 0
                ? -1 : Math.Max(0, Array.FindIndex(sources.Languages, label => label == language));
            _languageHint.Text = sources.Languages.Length == 0
                ? "No Microsoft desktop recognizer detected. Check Windows Language options → Speech, or use a trusted local whisper.cpp installation."
                : "Windows transcribes the selected language using in-memory audio. To translate, use whisper.cpp.";
            if (sources.Warning != null) Notify(sources.Warning, InfoBarSeverity.Warning);
        }
        catch
        {
            if (devices)
            {
                _devices = null;
                RefreshSourceChoices(null);
            }
            _windowsLanguage.ItemsSource = null;
            _windowsLanguage.PlaceholderText = "Refresh languages to retry";
            _languageHint.Text = "Could not list installed Microsoft desktop recognizers. Refresh languages to retry.";
            throw;
        }
        finally { _status.Text = "Input off"; }
    }

    private string EngineName => _engine.SelectedIndex == 1
        ? (_translate.IsChecked == true ? "whisper.cpp · English translation" : "whisper.cpp · Transcription")
        : _windowsLanguage.SelectedItem as string ?? "No Windows speech language selected";

    private async Task ChooseSpeechFileAsync(bool program)
    {
        string? path = await WithFloatingViewBehindAsync(() => OpenFileAsync(program ? ".exe" : ".bin"));
        if (path == null) return;
        var file = await CaptionsAsync<SpeechFile>(new { op = "inspectFile", path, kind = program ? "program" : "model" });
        if (program) _executable = file;
        else _model = file;
        (program ? _cliPath : _modelPath).Text = $"{file.Path} · {file.Bytes:N0} bytes";
    }

    private FrameworkElement SpeechPage()
    {
        _windowsLanguage.PlaceholderText = "Refresh languages first";
        _cliPath.IsTextSelectionEnabled = _modelPath.IsTextSelectionEnabled = true;
        var windows = Column(_windowsLanguage, IdleButton("Refresh languages", () => RefreshSourcesAsync(false)), _languageHint);
        var chooseCli = IdleButton("Choose CLI", () => ChooseSpeechFileAsync(true));
        var chooseModel = IdleButton("Choose model", () => ChooseSpeechFileAsync(false));
        var cli = Column(
            Note("Select only a trusted local whisper.cpp installation. It runs with your privileges and receives a temporary WAV for each block. Paths are not saved."),
            RustyUi.Inset(Column(chooseCli, _cliPath)), RustyUi.Inset(Column(chooseModel, _modelPath)),
            _spoken, _translate,
            Note("Use a multilingual, non-turbo model for English translation. The program must support JSON output (-oj)."));
        void UpdateEngine()
        {
            bool useCli = _engine.SelectedIndex == 1;
            cli.Visibility = ShowIf(useCli);
            windows.Visibility = ShowIf(!useCli);
            UpdateStart();
        }
        _engine.SelectionChanged += (_, _) => UpdateEngine();
        _windowsLanguage.SelectionChanged += (_, _) => UpdateEngine();
        _spoken.SelectionChanged += (_, _) => UpdateStart();
        _translate.Checked += (_, _) => UpdateEngine();
        _translate.Unchecked += (_, _) => UpdateEngine();
        UpdateEngine();
        var recognition = Card(Column(_engine, windows, cli));
        recognition.VerticalAlignment = VerticalAlignment.Top;
        var detection = Card(Column(Heading("Speech detection"), Adjust("Speech threshold", _threshold, "dBFS"),
            Adjust("Pause to finish", _pause, "ms"), Adjust("Maximum block", _block, "s"),
            Note("Lower the threshold for quiet voices. Shorter blocks reduce delay but may cut words. Each whisper.cpp block starts a new process."),
            SettingsButtons()));
        detection.VerticalAlignment = VerticalAlignment.Top;
        _recognitionPanel.Content = RustyUi.Pair(recognition, detection, 695, 1.12);
        return Column(_recognitionPanel, Note("Stop listening before changing the device, language or detection settings."));
    }

    private async Task StartListeningAsync()
    {
        var selected = SelectedDevice ?? throw new InvalidOperationException("Refresh and select a specific microphone or playback device.");
        int language = _windowsLanguage.SelectedIndex;
        string? label = _windowsLanguage.SelectedItem as string;
        bool useCli = _engine.SelectedIndex == 1;
        if (!useCli && language < 0) throw new InvalidOperationException("Choose an installed speech language or configure whisper.cpp in Speech.");
        if (useCli)
        {
            if (_executable == null || _model == null || _spoken.SelectedIndex < 0)
                throw new InvalidOperationException("Choose a trusted program, model and language in Speech.");
            if (!await ConfirmCaptionAsync("Allow this local program for this session?",
                $"{_executable.Path} · {_executable.Bytes:N0} bytes\n{_model.Path} · {_model.Bytes:N0} bytes\n{_spoken.SelectedItem} · {EngineName}\n\nThis program runs with your privileges and receives temporary WAV blocks in the Captions data folder. A crash may leave files behind. Use only software you trust.", "Allow program")) return;
        }
        string kind = selected.Output ? "System output" : "Microphone";
        string detail = selected.Output ? "Loopback hears every sound sent to this output, including alerts and calls."
                                        : "The microphone may pick up anyone nearby.";
        if (!await ConfirmCaptionAsync($"Listen to this {kind.ToLowerInvariant()}?",
            $"{selected.Label}\n{selected.Id}\n{EngineName}\n\n{detail} Start only with permission. Input continues when minimized or when the floating view closes. Stop with Ctrl+Space or Stop.", "Start listening")) return;
        _inputLabel = $"{kind} · {selected.Label} · {EngineName}";
        var request = new
        {
            op = "start", source = selected.Id, output = selected.Output, consent = true,
            engine = useCli ? "whisper" : "windows", language, label, programConsent = useCli,
            cli = new { executable = _executable?.Path, model = _model?.Path, language = useCli ? _codes[_spoken.SelectedIndex] : "auto", translate = _translate.IsChecked == true },
            preferences = SettingsJson, known = _cues.Count
        };
        ApplyReading(await CaptionsAsync<Reading>(request));
    }

    private async Task CancelPendingAsync()
    {
        if (_live is not { Stopping: true, Cancelled: false }) return;
        if (await ConfirmCaptionAsync("Discard unfinished audio?", "Stop processing queued speech. Already completed captions will stay in History.", "Cancel pending"))
            await PollAsync("cancel");
    }

    private async Task PollAsync(string command)
    {
        if (!Running) return;
        if (command != "poll" && _pendingCommand != "cancel") _pendingCommand = command;
        if (_polling) return;
        _polling = true;
        try
        {
            do
            {
                string op = _pendingCommand ?? "poll";
                _pendingCommand = null;
                ApplyReading(await CaptionsAsync<Reading>(new { op, known = _cues.Count, consent = op == "cancel" }));
            } while (Running && _pendingCommand != null);
        }
        catch (PreviewException) when (Running)
        {
            _status.Text = "Interrupted · requesting stop";
            _pendingCommand = "stop";
            throw;
        }
        finally { _polling = false; }
    }

    private void ApplyReading(Reading state)
    {
        bool refresh = state.First != _first || _live?.Interim != state.Live?.Interim || state.Added?.Length > 0
            || _live?.Stopping != state.Live?.Stopping;
        _live = state.Live;
        _interrupted = state.Interrupted;
        if (!_interrupted)
        {
            _duration = state.Elapsed;
            _first = state.First;
            _unexported = state.Dirty;
            if (state.Added is { Length: > 0 } batch) AddCues(batch);
        }
        _status.Text = _live?.Status ?? "Input off";
        if (_live is { } live)
        {
            double db = 20 * Math.Log10(Math.Max(live.Level, 0.0001));
            _meter.Value = Math.Clamp(db + 80, 0, 80);
            _meter.ShowPaused = db > -1 && !live.Closed;
            _inputInfo.Text = _inputLabel;
            _elapsed.Text = Clock(_duration);
            _completedCount.Text = $"{_cues.Count:N0}";
            _queuedCount.Text = $"{live.Queued:N0}";
            _skippedCount.Text = $"{live.Skipped:N0}";
            _signal.Text = (live.Closed ? "Input closed" : live.Level == 0 ? "No signal · check input" : $"Peak {db:F0} dBFS")
                + $" · Threshold {_threshold.Value:F0} dBFS" + (live.Gaps > 0 ? $" · {live.Gaps} audio gaps" : "");
            Title = $"{live.Status} · Rusty Captions";
            if (!_captureTimer.IsEnabled) _captureTimer.Start();
        }
        else
        {
            _pendingCommand = null;
            _captureTimer.Stop();
            Title = "Rusty Captions";
            ShowSessionSummary();
            if (_interrupted) Notify("The engine closed. Input is off. Copy received text before reopening.", InfoBarSeverity.Error);
            else if (state.Error != null) Notify(state.Error, InfoBarSeverity.Error);
            else if (state.Notice != null) Notify(state.Notice);
        }
        UpdateControls();
        if (refresh) RenderCaptions();
    }

    private void ShowSessionSummary() =>
        _inputInfo.Text = $"{Clock(_duration)} · {_cues.Count:N0} captions" + (_unexported ? " · Not exported" : "");

    private static FrameworkElement CaptionHelp()
    {
        static Grid Shortcut(string keys, string action)
        {
            var label = Note(action);
            label.VerticalAlignment = VerticalAlignment.Center;
            return RustyUi.Cells((RustyUi.Badge(keys), .85), (label, 1.3));
        }
        var consent = Card(Column(Heading("Listen with permission"),
            Note("Refresh reads device names and installed languages only. Start locks the chosen endpoint for this session. Loopback hears the entire selected output, not one app. Protected sound may be silent."),
            Note("Stop closes the device and finishes the queue. Cancel pending discards unfinished blocks, not completed captions. Minimizing or hiding the floating view does not stop input.")));
        var privacy = Card(Column(Heading("Where the audio goes"),
            Note("Windows speech uses finite in-memory audio. The optional local CLI receives temporary WAVs and produces JSON and diagnostics under %LOCALAPPDATA%\\Rusty\\Captions.WinUI. Only run trusted software. A crash may leave working files behind."),
            Note("There are no automatic transcript saves or downloads. Copy and export only when appropriate. Check automated wording before relying on it.")));
        var troubleshooting = Card(Column(Heading("Limits & troubleshooting"),
            Note("Sessions stop after 12 hours or at 20,000 phrases. Export and clear between unrelated recordings. The clock excludes gaps between sessions."),
            Note("No words? Check the selected source, microphone permissions and language. Lower the threshold for quiet voices. If the queue fills, choose longer blocks or a smaller model.")));
        var shortcuts = Card(Column(Heading("App shortcuts"),
            Shortcut("Ctrl+Space", "Start on Live or stop input"),
            Shortcut("Ctrl+L", "Toggle floating captions"),
            Shortcut("Esc", "Hide the floating view without stopping input"),
            Shortcut("Ctrl+Shift+C", "Copy latest phrase"),
            Shortcut("Ctrl+F", "Search History"),
            Shortcut("Ctrl+E", "Export all when stopped"),
            Shortcut("Ctrl+B", "Toggle navigation"),
            Shortcut("Ctrl+Alt+J", "Worksets and guide"),
            Shortcut("F1", "Help & privacy")));
        shortcuts.VerticalAlignment = VerticalAlignment.Top;
        return RustyUi.Pair(Column(consent, privacy, troubleshooting), shortcuts, 680, 1.16);
    }
}
