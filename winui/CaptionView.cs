using System.Text.Json;
using Microsoft.UI;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed class CaptionView
    {
        private readonly TextBlock _completed = new() { TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
        private readonly TextBlock _provisional = new()
        {
            TextWrapping = TextWrapping.Wrap, FontStyle = Windows.UI.Text.FontStyle.Italic, Opacity = 0.82
        };
        private int _theme = -1;
        public Border Panel { get; }

        public CaptionView()
        {
            AutomationProperties.SetName(_completed, "Completed captions");
            AutomationProperties.SetName(_provisional, "Provisional recognition");
            var lines = Column(_completed, _provisional);
            var scroll = new ScrollViewer
            {
                Content = lines, VerticalContentAlignment = VerticalAlignment.Center,
                HorizontalContentAlignment = HorizontalAlignment.Stretch
            };
            lines.SizeChanged += (_, _) => scroll.ChangeView(null, scroll.ScrollableHeight, null, true);
            Panel = Card(scroll);
        }

        public void Render(DisplaySettings settings, string text, string interim, string emptyMessage)
        {
            bool empty = text.Length == 0 && interim.Length == 0;
            _completed.Text = empty ? emptyMessage : text;
            _completed.IsTextSelectionEnabled = !empty;
            _completed.TextAlignment = empty ? TextAlignment.Center : TextAlignment.Left;
            _provisional.Text = interim;
            _completed.Visibility = ShowIf(empty || text.Length > 0);
            _provisional.Visibility = ShowIf(interim.Length > 0);
            _completed.FontSize = _provisional.FontSize = settings.Size;
            _completed.FontWeight = _provisional.FontWeight = settings.Bold
                ? Microsoft.UI.Text.FontWeights.SemiBold : Microsoft.UI.Text.FontWeights.Normal;
            if (_theme == settings.Theme) return;
            _theme = settings.Theme;
            if (settings.Theme == 0)
            {
                Panel.ClearValue(Border.BackgroundProperty);
                _completed.ClearValue(TextBlock.ForegroundProperty);
                _provisional.ClearValue(TextBlock.ForegroundProperty);
            }
            else
            {
                Panel.Background = new SolidColorBrush(settings.Theme == 3 ? Colors.White : Colors.Black);
                _completed.Foreground = _provisional.Foreground = new SolidColorBrush(settings.Theme switch
                {
                    2 => Colors.Yellow,
                    3 => Colors.Black,
                    _ => Colors.White
                });
            }
        }
    }

    private readonly CaptionView _liveView = new(), _appearanceView = new();
    private readonly Slider _textSize = Scale(18, 72, 32);
    private readonly Slider _recentCount = Scale(1, 6, 2);
    private readonly CheckBox _bold = new() { Content = "Semibold" };
    private readonly CheckBox _showTimes = new() { Content = "Timestamps" };
    private readonly CheckBox _pinned = new() { Content = "Float always on top" };
    private readonly ComboBox _colors = Choice("Caption colors", "App theme", "White on black", "Yellow on black", "Black on white");
    private readonly List<Button> _floatButtons = [];
    private readonly List<ContentControl> _restorePanels = [];
    private readonly List<TextBlock> _settingsNotes = [];
    private Window? _float;
    private CaptionView? _floatingView;
    private TextBlock? _floatingStatus;
    private Button? _floatingStop;
    private CheckBox? _floatingPin;
    private bool _applyingSettings, _reviewingCaption;

    private DisplaySettings CurrentSettings => new((int)_textSize.Value, (int)_recentCount.Value, _bold.IsChecked == true,
        _showTimes.IsChecked == true, _colors.SelectedIndex, _pinned.IsChecked == true, (int)_threshold.Value,
        (int)_pause.Value, (int)_block.Value);
    private JsonElement SettingsJson => JsonSerializer.SerializeToElement(CurrentSettings, JsonSerializerOptions.Web);

    private static Slider Scale(int min, int max, int value, int step = 1) => new()
    {
        Minimum = min, Maximum = max, Value = value, StepFrequency = step, SmallChange = step, LargeChange = 2 * step
    };

    private static FrameworkElement Adjust(string name, Slider field, string unit = "")
    {
        AutomationProperties.SetName(field, name);
        var reading = RustyUi.Cell("", numeric: true);
        void Update() => reading.Text = $"{field.Value:F0} {unit}".TrimEnd();
        field.ValueChanged += (_, _) => Update();
        Update();
        var control = Column(RustyUi.Cells((RustyUi.Cell(name), 1.8), (reading, 1)), field);
        control.Spacing = 0;
        return control;
    }

    private void ApplySettings(DisplaySettings settings)
    {
        _applyingSettings = true;
        _colors.SelectedIndex = settings.Theme;
        _textSize.Value = settings.Size;
        _recentCount.Value = settings.Phrases;
        _bold.IsChecked = settings.Bold;
        _showTimes.IsChecked = settings.Times;
        _pinned.IsChecked = settings.Pinned;
        _threshold.Value = settings.Threshold;
        _pause.Value = settings.Pause;
        _block.Value = settings.Block;
        _applyingSettings = false;
        RenderCaptions();
    }

    private async Task SaveDisplayAsync()
    {
        if (!_ready || _captionsBusy) return;
        if (_interrupted) throw new InvalidOperationException("Reopen Captions before saving settings.");
        _captionsBusy = true;
        UpdateControls();
        try
        {
            if (_repairSettings && !await ConfirmCaptionAsync("Replace invalid settings?",
                "The saved display and speech detection settings could not be read. Replace them with the values shown in Appearance and Speech?", "Replace settings")) return;
            _savedSettings = await CaptionsAsync<DisplaySettings>(new { op = "saveSettings", preferences = SettingsJson, repair = _repairSettings });
            _repairSettings = false;
            UpdateSettingsNotes();
            Notify("Settings saved. Devices, languages, program and model paths stay session-only.", InfoBarSeverity.Success);
        }
        finally
        {
            _captionsBusy = false;
            UpdateControls();
        }
    }

    private FrameworkElement SettingsButtons()
    {
        var note = Note("");
        _settingsNotes.Add(note);
        var restore = Host();
        _restorePanels.Add(restore);
        restore.Content = IdleButton("Restore defaults", () =>
        {
            if (_defaultSettings != null) ApplySettings(_defaultSettings);
            Notify("Defaults applied. Save to keep them.");
            return Task.CompletedTask;
        });
        return Column(RustyUi.Toolbar(ActionButton("Save display & detection", SaveDisplayAsync, true), restore), note);
    }

    private void UpdateSettingsNotes()
    {
        if (!_ready || _applyingSettings) return;
        string text = _repairSettings ? "Existing settings are invalid. Save to review replacing them."
            : _savedSettings != CurrentSettings ? "Unsaved display or detection changes." : "";
        foreach (var note in _settingsNotes)
        {
            note.Text = text;
            note.Visibility = ShowIf(text.Length != 0);
        }
    }

    private FrameworkElement AppearancePage()
    {
        _colors.SelectionChanged += (_, _) => RenderCaptions();
        _textSize.ValueChanged += (_, _) => RenderCaptions();
        _recentCount.ValueChanged += (_, _) => RenderCaptions();
        foreach (var slider in new[] { _threshold, _pause, _block })
            slider.ValueChanged += (_, _) => UpdateSettingsNotes();
        foreach (var toggle in new[] { _bold, _showTimes, _pinned })
        {
            toggle.Checked += (_, _) => RenderCaptions();
            toggle.Unchecked += (_, _) => RenderCaptions();
        }
        var controls = Card(Column(_colors, Adjust("Text size", _textSize), Adjust("Recent phrases", _recentCount),
            RustyUi.Toolbar(_bold, _showTimes, _pinned), SettingsButtons(),
            Note("Changes apply to both caption views. Stop listening before restoring defaults or adjusting detection.")));
        controls.VerticalAlignment = VerticalAlignment.Top;
        var preview = Column(Heading("Caption preview"), _appearanceView.Panel,
            Note("Use the floating window’s frame to move or resize it. Closing it hides the view without stopping input."));
        const double split = 708;
        var scroll = new ScrollViewer { Content = RustyUi.Pair(controls, preview, split, .84) };
        scroll.SizeChanged += (_, args) => _appearanceView.Panel.Height = args.NewSize.Width < split
            ? Math.Clamp(args.NewSize.Height * .45, 182, 420) : Math.Max(218, args.NewSize.Height - 90);
        return scroll;
    }

    private void RenderCaptions()
    {
        if (!_ready || _applyingSettings) return;
        UpdateSettingsNotes();
        var settings = CurrentSettings;
        int start = Math.Max(_first, _cues.Count - settings.Phrases);
        string text = string.Join("\n", _cues.Skip(start).Select(row =>
            settings.Times ? $"{Clock(row.Start)}   {row.Text}" : row.Text));
        string interim = _live?.Interim ?? "";
        string placeholder = _live switch
        {
            { Stopping: true } => "Finishing recognition…",
            not null => "Waiting for speech…",
            _ => "Start listening to see captions here."
        };
        _liveView.Render(settings, text, interim, placeholder);
        _appearanceView.Render(settings, text, interim, "This is how your captions will look.");
        _floatingView?.Render(settings, text, interim, placeholder);
        if (_floatingPin != null && _floatingPin.IsChecked != settings.Pinned) _floatingPin.IsChecked = settings.Pinned;
        UpdatePin();
    }

    private void UpdatePin()
    {
        bool pinned = !_reviewingCaption && _pinned.IsChecked == true;
        if (_float?.AppWindow.Presenter is OverlappedPresenter presenter && presenter.IsAlwaysOnTop != pinned)
            presenter.IsAlwaysOnTop = pinned;
    }

    private async Task<T> WithFloatingViewBehindAsync<T>(Func<Task<T>> show)
    {
        if (_reviewingCaption) throw new InvalidOperationException("Finish the current review first.");
        _reviewingCaption = true;
        try
        {
            UpdatePin();
            if (_float != null) Activate();
            return await show();
        }
        finally
        {
            _reviewingCaption = false;
            UpdatePin();
        }
    }

    private Task<bool> ConfirmCaptionAsync(string title, string detail, string action) =>
        WithFloatingViewBehindAsync(() => ConfirmAsync(title, detail, action));

    private Button FloatButton()
    {
        var button = ActionButton("Float captions", ToggleFloatAsync);
        ToolTipService.SetToolTip(button, "Show or hide the caption window (Ctrl+L)");
        _floatButtons.Add(button);
        return button;
    }

    private void UpdateFloatingStatus()
    {
        if (_float == null || _floatingStatus == null || _floatingStop == null) return;
        _floatingStatus.Text = _live is { } live
            ? $"{live.Status} · {Clock(_duration)} · {live.Queued} pending" : _status.Text;
        ToolTipService.SetToolTip(_floatingStatus, _floatingStatus.Text);
        _floatingStop.Visibility = ShowIf(_live is { Cancelled: false });
        _floatingStop.Content = _live is { Stopping: true } ? "Cancel pending" : "Stop";
        _float.Title = $"{_status.Text} · Rusty Captions";
    }

    private async Task StopFloatingAsync()
    {
        if (_live is not { Stopping: true })
        {
            await PollAsync("stop");
            return;
        }
        await CancelPendingAsync();
    }

    private Task ToggleFloatAsync()
    {
        if (!_ready) return Task.CompletedTask;
        if (_float is { } existing)
        {
            existing.Close();
            return Task.CompletedTask;
        }
        var window = new Window();
        _float = window;
        _floatingView = new CaptionView();
        _floatingStatus = Label(_status.Text);
        _floatingStop = ActionButton("Stop", StopFloatingAsync, true);
        var pin = new CheckBox { Content = "Pin", IsChecked = _pinned.IsChecked };
        _floatingPin = pin;
        pin.Checked += (_, _) => _pinned.IsChecked = true;
        pin.Unchecked += (_, _) => _pinned.IsChecked = false;
        var smaller = ActionButton("A−", () =>
        {
            _textSize.Value = Math.Max(18, _textSize.Value - 2);
            return Task.CompletedTask;
        });
        var larger = ActionButton("A+", () =>
        {
            _textSize.Value = Math.Min(72, _textSize.Value + 2);
            return Task.CompletedTask;
        });
        AutomationProperties.SetName(smaller, "Decrease caption size");
        AutomationProperties.SetName(larger, "Increase caption size");
        ToolTipService.SetToolTip(smaller, "Decrease caption size");
        ToolTipService.SetToolTip(larger, "Increase caption size");
        ToolTipService.SetToolTip(pin, "Keep this window above other apps");
        var root = new Grid { RowSpacing = 8 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition());
        root.Children.Add(Row(_floatingStop, _floatingStatus, RustyUi.Toolbar(smaller, larger, pin)));
        Grid.SetRow(_floatingView.Panel, 1);
        root.Children.Add(_floatingView.Panel);
        var escape = new KeyboardAccelerator { Key = VirtualKey.Escape };
        escape.Invoked += (_, args) => { args.Handled = true; window.Close(); };
        var hide = new KeyboardAccelerator { Key = VirtualKey.L, Modifiers = VirtualKeyModifiers.Control };
        hide.Invoked += (_, args) => { args.Handled = true; window.Close(); };
        var copy = new KeyboardAccelerator { Key = VirtualKey.C, Modifiers = VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift };
        copy.Invoked += async (_, args) => { args.Handled = true; await GuardAsync(CopyLatestAsync); };
        var stop = new KeyboardAccelerator { Key = VirtualKey.Space, Modifiers = VirtualKeyModifiers.Control };
        stop.Invoked += async (_, args) =>
        {
            args.Handled = true;
            await GuardAsync(() => PollAsync("stop"));
        };
        root.KeyboardAccelerators.Add(escape);
        root.KeyboardAccelerators.Add(hide);
        root.KeyboardAccelerators.Add(copy);
        root.KeyboardAccelerators.Add(stop);
        var surface = RustyUi.Inset(root);
        surface.CornerRadius = new CornerRadius(0);
        surface.RequestedTheme = Root.ActualTheme;
        window.Content = surface;
        window.AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "App.ico"));
        double scale = Root.XamlRoot.RasterizationScale;
        window.AppWindow.Resize(new SizeInt32((int)(745 * scale), (int)(250 * scale)));
        if (window.AppWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.PreferredMinimumWidth = (int)(470 * scale);
            presenter.PreferredMinimumHeight = (int)(170 * scale);
        }
        window.Closed += (_, _) =>
        {
            _float = null;
            _floatingView = null;
            _floatingPin = null;
            _floatingStop = null;
            _floatingStatus = null;
            foreach (var button in _floatButtons) button.Content = "Float captions";
            if (Running) Notify("Floating view hidden. Use Stop to end input.");
        };
        foreach (var button in _floatButtons) button.Content = "Hide window";
        UpdateFloatingStatus();
        RenderCaptions();
        window.Activate();
        return Task.CompletedTask;
    }
}
