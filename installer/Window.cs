using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Imaging;

internal class Wizard
{
    static readonly Assembly Source = Assembly.GetExecutingAssembly();
    readonly Window window;
    readonly bool remove;
    bool busy, done;
    string dir;
    T Control<T>(string name) where T : FrameworkElement { return (T)window.FindName(name); }
    void Display(string name, bool visible) { Control<FrameworkElement>(name).Visibility = visible ? Visibility.Visible : Visibility.Collapsed; }
    Button ActionButton { get { return Control<Button>("Primary"); } }
    CheckBox Erase { get { return Control<CheckBox>("Erase"); } }

    // /ARGS 之后是旧版应用的启动参数，不能将其当作安装指令。
    internal static bool IsUpdate(string[] args)
    {
        return args.TakeWhile(arg => arg != "/ARGS").Contains("/UPDATE");
    }

    internal static string RestartArguments(string[] args)
    {
        return args.SkipWhile(arg => arg != "/ARGS").Contains("--minimized") ? "--minimized" : "";
    }

    [STAThread]
    static int Main(string[] args)
    {
        try
        {
            bool remove = !Source.GetManifestResourceNames().Contains(Deployment.App);
            // 从临时副本执行卸载，避免卸载器自身锁住安装目录。
            if (remove && !args.Contains("/REMOVE"))
            {
                string temp = Path.Combine(Path.GetTempPath(), "CodexAegis-" + Guid.NewGuid().ToString("N") + ".exe");
                File.Copy(Source.Location, temp);
                Process.Start(temp, "/REMOVE");
                return 0;
            }
            bool created;
            using (var mutex = new Mutex(false, @"Local\CodexAegis_Setup", out created))
            {
                if (!created) throw new IOException("已有安装或卸载窗口，请先完成操作。");
                bool update = !remove && IsUpdate(args);
                if ((remove || update) && Deployment.Installed == null)
                    throw new IOException("没有找到安装记录，请重新运行安装程序。");
                var wizard = new Wizard(remove, update);
                if (update)
                {
                    wizard.busy = true;
                    string launchArgs = RestartArguments(args);
                    wizard.window.ContentRendered += (s,e) => wizard.RunUpdate(launchArgs);
                }
                wizard.window.ShowDialog();
                return wizard.done ? 0 : 1;
            }
        }
        catch (Exception e) { MessageBox.Show(e.Message, "Codex Aegis", MessageBoxButton.OK, MessageBoxImage.Error); return 1; }
    }

    internal Wizard(bool uninstall, bool automatic)
    {
        remove = uninstall;
        using (var stream = Source.GetManifestResourceStream("Window.xaml"))
            window = (Window)XamlReader.Load(stream);
        var bitmap = new BitmapImage();
        using (var stream = Source.GetManifestResourceStream("brand.png"))
        {
            bitmap.BeginInit();
            bitmap.CacheOption = BitmapCacheOption.OnLoad;
            bitmap.StreamSource = stream;
            bitmap.EndInit();
        }
        window.Icon = bitmap;
        window.Closing += (s,e) => e.Cancel = busy;
        if (automatic)
        {
            // 在首次绘制前切换至仅显示进度的布局，不进入手动安装流程。
            window.Title = "正在更新 Codex Aegis";
            window.Width = 396;
            Control<Grid>("Layout").MinHeight = 0;
            Control<StackPanel>("Body").Margin = new Thickness(24,22,24,12);
            Control<StackPanel>("Progress").Width = Double.NaN;
            foreach (var name in new[] { "Bar", "Artwork", "Product", "Info", "Primary", "Custom" }) Display(name, false);
            Control<Image>("UpdateBrand").Source = bitmap;
            Control<TextBlock>("UpdateVersion").Text = "v" + Deployment.VersionText + "  ·  完成后自动重启";
            Display("UpdateHeader", true);
            Display("Progress", true);
            Progress(0, "正在等待旧版本退出");
            return;
        }
        Control<Image>("Brand").Source = bitmap;
        DrawWaves(Control<Canvas>("Waves"));
        Control<TextBlock>("Caption").Text = remove ? "卸载程序" : "安装程序";
        Control<TextBlock>("Info").Text = remove ? "将移除应用程序及其快捷方式" : "Windows x64   ·   v" + Deployment.VersionText;
        Control<DockPanel>("Bar").MouseLeftButtonDown += (s,e) => { if (e.ButtonState == MouseButtonState.Pressed) window.DragMove(); };
        Control<Button>("Exit").Click += (s,e) => window.Close();
        Control<TextBox>("Location").Text = Deployment.Installed ?? Deployment.DefaultDir;
        Control<CheckBox>("Desktop").IsChecked = Deployment.Desktop;
        Control<Button>("Browse").Click += (s,e) => {
            using (var picker = new System.Windows.Forms.FolderBrowserDialog())
            {
                picker.Description = "选择父目录，程序将安装到其中的 Codex Aegis 文件夹";
                if (picker.ShowDialog() == System.Windows.Forms.DialogResult.OK)
                    Control<TextBox>("Location").Text = Path.Combine(picker.SelectedPath, "Codex Aegis");
            }
        };
        Control<Button>("Custom").Click += (s,e) => {
            bool open = !Control<StackPanel>("Options").IsVisible;
            Display("Options", open);
            Control<Button>("Custom").Content = open ? "收起选项 ﹁" : "自定义安装 ﹀";
        };
        Erase.Checked += (s,e) => Warning();
        Erase.Unchecked += (s,e) => Warning();
        Control<CheckBox>("EraseMail").Checked += (s,e) => Warning();
        Control<CheckBox>("EraseMail").Unchecked += (s,e) => Warning();
        Warning();
        Initial();
        ActionButton.Click += (s,e) => Run();
    }

    void Initial()
    {
        Display("Progress", false);
        Display("Removal", remove);
        Display("Custom", !remove && Deployment.Installed == null);
        Display("Primary", true);
        if (remove)
        {
            ActionButton.Content = "卸载";
            ActionButton.Foreground = Brushes.White;
            ActionButton.Background = new SolidColorBrush(Color.FromRgb(196,62,77));
        }
        else if (Deployment.Installed != null) ActionButton.Content = "覆盖安装并保留数据";
    }

    void Warning()
    {
        bool clear = Erase.IsChecked == true || Control<CheckBox>("EraseMail").IsChecked == true;
        var warning = Control<TextBlock>("Warning");
        warning.Text = clear ? "将永久删除所选的本机数据，便携版也会受到影响。" : "默认保留所有数据，重新安装后可继续使用。";
        warning.Foreground = clear ? Brushes.LightPink : Brushes.LightSteelBlue;
    }

    void Progress(int value, string phase)
    {
        window.Dispatcher.Invoke(new Action(() => {
            Control<TextBlock>("TaskName").Text = phase;
            Control<ProgressBar>("Meter").Value = value;
            Control<TextBlock>("Percent").Text = value + "%";
        }));
    }

    static void Launch(string path, string args)
    {
        Process.Start(new ProcessStartInfo(Path.Combine(path, Deployment.App), args) { WorkingDirectory = path });
    }

    async void RunUpdate(string launchArgs)
    {
        if (dir != null) return;
        dir = Deployment.Installed;
        bool installed = false;
        try
        {
            await Task.Run(() => Deployment.Install(dir, Deployment.Desktop, Progress, true));
            installed = true;
            Launch(dir, launchArgs);
            done = true;
        }
        catch (Exception e)
        {
            string message = installed ? "更新已完成，请手动启动 Codex Aegis。" : "更新未完成，请重新打开 Codex Aegis 后重试。";
            MessageBox.Show(window, message + Environment.NewLine + e.Message, "Codex Aegis", MessageBoxButton.OK, MessageBoxImage.Warning);
        }
        finally
        {
            busy = false;
            window.Close();
        }
    }

    async void Run()
    {
        if (busy) return;
        try
        {
            if (!done)
            {
                bool clear = remove && Erase.IsChecked == true;
                bool clearMail = remove && Control<CheckBox>("EraseMail").IsChecked == true;
                string scope = (clear ? "\n· 设置、背景、账号存档和日志" : "") +
                    (clearMail ? "\n· 本机邮箱、授权、已收邮件、邮箱备份和定时计划" : "");
                if ((clear || clearMail) && MessageBox.Show(window, "以下数据由安装版和便携版共用，删除后无法恢复。" + scope + "\n确认继续？",
                    "卸载并删除应用数据", MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) != MessageBoxResult.Yes) return;
                dir = Control<TextBox>("Location").Text.Trim();
                bool desktop = Control<CheckBox>("Desktop").IsChecked == true;
                busy = true;
                Control<Button>("Exit").IsEnabled = false;
                foreach (var name in new[] { "Options", "Custom", "Removal", "Primary" }) Display(name, false);
                Display("Progress", true);
                Progress(0, "正在准备");
                await Task.Run(() => {
                    if (remove) Deployment.Remove(clear, clearMail, Progress);
                    else Deployment.Install(dir, desktop, Progress);
                });
                busy = false;
                done = true;
                Control<Button>("Exit").IsEnabled = true;
                Display("Progress", false);
                Display("Primary", true);
                Control<TextBlock>("Info").Text = remove ? (clear || clearMail ? "卸载完成，已清理所选数据" : "卸载完成，已保留应用数据") : "✓  安装完成";
                ActionButton.Content = remove ? "完成" : "立即启动　→";
                return;
            }
            if (!remove) Launch(dir, "");
            window.Close();
        }
        catch (Exception e)
        {
            busy = false;
            Control<Button>("Exit").IsEnabled = true;
            if (!done) Initial();
            MessageBox.Show(window, e.Message, "Codex Aegis", MessageBoxButton.OK, MessageBoxImage.Warning);
        }
    }

    internal static void DrawWaves(Canvas canvas)
    {
        var brush = new LinearGradientBrush(Color.FromRgb(56,166,238), Color.FromRgb(88,244,215), 0);
        for (int i=0; i<24; i++)
        {
            var figure = new PathFigure { StartPoint = new Point(-25, 79+i*4) };
            figure.Segments.Add(new BezierSegment(new Point(90,15+i*9),new Point(146,215-i*3.8),new Point(283,108),true));
            figure.Segments.Add(new BezierSegment(new Point(420,1+i*3.8),new Point(494,31+i*8.4),new Point(610,98-i*2),true));
            canvas.Children.Add(new System.Windows.Shapes.Path { Data = new PathGeometry(new[]{figure}), Stroke=brush, StrokeThickness=.8, Opacity=.26+i*.012 });
        }
    }
}
