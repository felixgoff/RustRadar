// The Windows interface: WinUI 3 in XAML islands over the map's window: a pane along the left, the
// map's buttons at the right, and the card beside the pointer and the speed limits' key, which the
// mouse goes through. Made from the document crates/app/src/native.rs hands over
// (`Model::document`), whose `Model::action` takes the commands sent back. Built by build.ps1 into
// winui\rustradar_native.dll, which native.rs loads; if anything here fails, the interface Rust
// draws stays.

#include <windows.h>
#undef GetCurrentTime
#include <commctrl.h>
#include <unknwn.h>

#include <algorithm>
#include <functional>
#include <memory>
#include <string>
#include <vector>

#include <Microsoft.UI.Dispatching.Interop.h>
#include <winrt/Microsoft.UI.Content.h>
#include <winrt/Microsoft.UI.Dispatching.h>
#include <winrt/Microsoft.UI.Input.h>
#include <winrt/Microsoft.UI.Interop.h>
#include <winrt/Microsoft.UI.Xaml.Automation.h>
#include <winrt/Microsoft.UI.Xaml.Controls.Primitives.h>
#include <winrt/Microsoft.UI.Xaml.Controls.h>
#include <winrt/Microsoft.UI.Xaml.Hosting.h>
#include <winrt/Microsoft.UI.Xaml.Input.h>
#include <winrt/Microsoft.UI.Xaml.Interop.h>
#include <winrt/Microsoft.UI.Xaml.Markup.h>
#include <winrt/Microsoft.UI.Xaml.Media.Imaging.h>
#include <winrt/Microsoft.UI.Xaml.Media.h>
#include <winrt/Microsoft.UI.Xaml.Shapes.h>
#include <winrt/Microsoft.UI.Xaml.XamlTypeInfo.h>
#include <winrt/Microsoft.UI.Xaml.h>
#include <winrt/Microsoft.Windows.ApplicationModel.Resources.h>
#include <winrt/Windows.ApplicationModel.DataTransfer.h>
#include <winrt/Windows.Data.Json.h>
#include <winrt/Windows.Foundation.Collections.h>
#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.Graphics.h>
#include <winrt/Windows.Storage.Streams.h>
#include <winrt/Windows.System.h>
#include <winrt/Windows.UI.Xaml.Interop.h>
#include <winrt/Windows.UI.h>
#include <winrt/Windows.Web.Http.Headers.h>
#include <winrt/Windows.Web.Http.h>

using namespace winrt;
using namespace winrt::Microsoft::UI::Xaml;
using namespace winrt::Microsoft::UI::Xaml::Controls;
using winrt::Microsoft::UI::Xaml::Automation::AutomationProperties;
using winrt::Microsoft::UI::Xaml::Hosting::DesktopWindowXamlSource;
using winrt::Windows::Data::Json::JsonArray;
using winrt::Windows::Data::Json::JsonObject;
using winrt::Windows::Data::Json::JsonValue;
using winrt::Windows::Data::Json::JsonValueType;
using winrt::Windows::Foundation::IInspectable;

namespace {

using Send = void (*)(const char*);

constexpr int PANE = 360;     // the pane's width
constexpr int BUTTONS = 48;   // the buttons' column
constexpr int BUTTONS_H = 268;

std::wstring g_folder;  // this library's, with WinUI's own beside it

void log(const char* what) {
    OutputDebugStringA(what);
    fprintf(stderr, "native interface: %s\n", what);
}

/// WinUI's classes are found through this library's manifest (build.ps1), not a system-wide
/// installation: XAML's threads and windows inherit the context they are made in.
struct Context {
    ULONG_PTR cookie{};
    bool active = false;
    Context() {
        static HANDLE context = [] {
            auto manifest = g_folder + L"\\winui.manifest";
            ACTCTXW info{sizeof(info)};
            info.lpSource = manifest.c_str();
            info.dwFlags = ACTCTX_FLAG_ASSEMBLY_DIRECTORY_VALID;
            info.lpAssemblyDirectory = g_folder.c_str();
            return CreateActCtxW(&info);
        }();
        if (context == INVALID_HANDLE_VALUE) throw_last_error();
        active = ActivateActCtx(context, &cookie);
    }
    ~Context() {
        if (active) DeactivateActCtx(0, cookie);
    }
};

/// The application XAML needs: WinUI's control styles and their types.
struct App : ApplicationT<App, Markup::IXamlMetadataProvider> {
    App() {
        // WinUI's resources, beside this library rather than beside the .exe
        ResourceManagerRequested([](auto&&, ResourceManagerRequestedEventArgs const& args) {
            args.CustomResourceManager(winrt::Microsoft::Windows::ApplicationModel::Resources::ResourceManager(g_folder + L"\\resources.pri"));
        });
        // an error in the interface is no reason to end the app
        UnhandledException([](auto&&, UnhandledExceptionEventArgs const& args) {
            log((to_string(args.Message()) + " " + std::to_string(static_cast<int32_t>(args.Exception()))).c_str());
            args.Handled(true);
        });
    }
    Markup::IXamlType GetXamlType(winrt::Windows::UI::Xaml::Interop::TypeName const& type) { return provider().GetXamlType(type); }
    Markup::IXamlType GetXamlType(hstring const& name) { return provider().GetXamlType(name); }
    com_array<Markup::XmlnsDefinition> GetXmlnsDefinitions() { return provider().GetXmlnsDefinitions(); }

private:
    XamlTypeInfo::XamlControlsXamlMetaDataProvider provider() {
        if (!m_provider) m_provider = XamlTypeInfo::XamlControlsXamlMetaDataProvider();
        return m_provider;
    }
    XamlTypeInfo::XamlControlsXamlMetaDataProvider m_provider{nullptr};
};

// ---- the document -------------------------------------------------------------------------------

hstring str(JsonObject const& o, std::wstring_view key) {
    auto v = o.TryLookup(key);
    return v && v.ValueType() == JsonValueType::String ? v.GetString() : hstring{};
}
bool flag(JsonObject const& o, std::wstring_view key) {
    auto v = o.TryLookup(key);
    return v && v.ValueType() == JsonValueType::Boolean && v.GetBoolean();
}
double num(JsonObject const& o, std::wstring_view key) {
    auto v = o.TryLookup(key);
    return v && v.ValueType() == JsonValueType::Number ? v.GetNumber() : 0.0;
}
JsonObject obj(JsonObject const& o, std::wstring_view key) {
    auto v = o.TryLookup(key);
    return v && v.ValueType() == JsonValueType::Object ? v.GetObject() : JsonObject{nullptr};
}
std::vector<JsonObject> arr(JsonObject const& o, std::wstring_view key) {
    std::vector<JsonObject> out;
    auto v = o.TryLookup(key);
    if (v && v.ValueType() == JsonValueType::Array)
        for (auto const& item : v.GetArray()) out.push_back(item.GetObject());
    return out;
}

// ---- pieces -------------------------------------------------------------------------------------

constexpr wchar_t PANE_XAML[] = LR"xaml(
<Grid xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
      Background="{ThemeResource ApplicationPageBackgroundThemeBrush}">
  <Grid.RowDefinitions><RowDefinition Height="Auto"/><RowDefinition Height="*"/><RowDefinition Height="Auto"/></Grid.RowDefinitions>
  <StackPanel x:Name="Notices"/>
  <Grid x:Name="Browse" Grid.Row="1">
    <Grid.RowDefinitions><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="*"/></Grid.RowDefinitions>
    <Grid Margin="12,12,12,4" ColumnSpacing="8">
      <Grid.ColumnDefinitions><ColumnDefinition Width="*"/><ColumnDefinition Width="Auto"/></Grid.ColumnDefinitions>
      <AutoSuggestBox x:Name="Search" QueryIcon="Find" UpdateTextOnSelect="False" MaxSuggestionListHeight="480"/>
      <Button x:Name="Filters" Grid.Column="1" Height="32" ToolTipService.ToolTip="Filters (F)" AutomationProperties.Name="Filters">
        <StackPanel Orientation="Horizontal" Spacing="6"><FontIcon Glyph="&#xE71C;" FontSize="14"/><TextBlock x:Name="FilterCount" FontWeight="SemiBold"/></StackPanel>
      </Button>
    </Grid>
    <SelectorBar x:Name="Modes" Grid.Row="1" Margin="4,0"/>
    <Grid Grid.Row="2" Margin="16,8,12,4">
      <TextBlock x:Name="ListTitle" Style="{StaticResource BodyStrongTextBlockStyle}" VerticalAlignment="Center"/>
      <ComboBox x:Name="Sort" HorizontalAlignment="Right"/>
    </Grid>
    <ListView x:Name="List" Grid.Row="4" IsItemClickEnabled="True" SelectionMode="Single" Padding="4,0"/>
    <StackPanel x:Name="Status" Grid.Row="3" Margin="16" Spacing="12">
      <ProgressRing x:Name="Loading" Width="28" Height="28"/>
      <TextBlock x:Name="Message" TextWrapping="Wrap" Foreground="{ThemeResource TextFillColorSecondaryBrush}"/>
      <Button x:Name="Retry" Content="Try again"/>
    </StackPanel>
  </Grid>
  <Grid x:Name="Detail" Grid.Row="1" Visibility="Collapsed">
    <Grid.RowDefinitions><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="*"/></Grid.RowDefinitions>
    <Grid Margin="16,12,8,8" ColumnSpacing="10">
      <Grid.ColumnDefinitions><ColumnDefinition Width="Auto"/><ColumnDefinition Width="*"/></Grid.ColumnDefinitions>
      <Border Background="White" CornerRadius="6" Padding="3" Width="40" Height="40" VerticalAlignment="Top" Visibility="Collapsed"><Image x:Name="Logo" Stretch="Uniform"/></Border>
      <StackPanel Grid.Column="1" Margin="0,0,44,0">
        <TextBlock x:Name="Title" Style="{StaticResource SubtitleTextBlockStyle}" TextWrapping="Wrap"/>
        <TextBlock x:Name="Subtitle" Foreground="{ThemeResource TextFillColorSecondaryBrush}" TextWrapping="Wrap"/>
        <TextBlock x:Name="Badges" FontWeight="SemiBold" Foreground="{ThemeResource SystemFillColorCautionBrush}"/>
      </StackPanel>
      <Button x:Name="Close" Grid.Column="1" HorizontalAlignment="Right" VerticalAlignment="Top" AutomationProperties.Name="Close" Style="{StaticResource DefaultButtonStyle}">
        <SymbolIcon Symbol="Cancel"/>
      </Button>
    </Grid>
    <StackPanel Grid.Row="1" Orientation="Horizontal" Spacing="8" Margin="16,0,12,8">
      <ToggleButton x:Name="Follow" Content="Follow"/>
      <Button x:Name="Reload" Content="Reload"/>
      <Button x:Name="ShowAirport" Content="Show on map"/>
      <HyperlinkButton x:Name="Link"/>
    </StackPanel>
    <SelectorBar x:Name="Tabs" Grid.Row="2" Margin="4,0"/>
    <ScrollViewer Grid.Row="3"><StackPanel x:Name="Facts" Margin="16,0,16,16" Spacing="6"/></ScrollViewer>
  </Grid>
  <Grid x:Name="Options" Grid.Row="1" Visibility="Collapsed">
    <Grid.RowDefinitions><RowDefinition Height="Auto"/><RowDefinition Height="*"/></Grid.RowDefinitions>
    <Grid Margin="16,12,8,8">
      <TextBlock x:Name="OptionsTitle" Style="{StaticResource SubtitleTextBlockStyle}" VerticalAlignment="Center"/>
      <StackPanel Orientation="Horizontal" Spacing="8" HorizontalAlignment="Right">
        <Button x:Name="OptionsReset"/>
        <Button x:Name="OptionsClose" AutomationProperties.Name="Close"><SymbolIcon Symbol="Cancel"/></Button>
      </StackPanel>
    </Grid>
    <ScrollViewer Grid.Row="1"><StackPanel x:Name="Items" Margin="16,0,16,16" Spacing="8"/></ScrollViewer>
  </Grid>
  <TextBlock x:Name="Credits" Grid.Row="2" Margin="16,6,16,8" FontSize="10" TextWrapping="Wrap" Foreground="{ThemeResource TextFillColorSecondaryBrush}"/>
</Grid>)xaml";

constexpr wchar_t BUTTONS_XAML[] = LR"xaml(
<StackPanel xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
      Background="{ThemeResource ApplicationPageBackgroundThemeBrush}" Padding="4" Spacing="4">
  <Button x:Name="Layers" Width="40" Height="40" Padding="0" ToolTipService.ToolTip="Map layers and settings" AutomationProperties.Name="Map layers and settings"><FontIcon Glyph="&#xE81E;" FontSize="18"/></Button>
  <Button x:Name="Tilt" Width="40" Height="40" Padding="0" Content="3D" FontWeight="SemiBold" ToolTipService.ToolTip="Tilt (T)" AutomationProperties.Name="Tilt"/>
  <Button x:Name="North" Width="40" Height="40" Padding="0" ToolTipService.ToolTip="Reset to north up (N)" AutomationProperties.Name="Reset to north up">
    <FontIcon Glyph="&#xE74A;" FontSize="18" RenderTransformOrigin="0.5,0.5"><FontIcon.RenderTransform><RotateTransform x:Name="Turn"/></FontIcon.RenderTransform></FontIcon>
  </Button>
  <Button x:Name="In" Width="40" Height="40" Padding="0" ToolTipService.ToolTip="Zoom in (+)" AutomationProperties.Name="Zoom in"><SymbolIcon Symbol="Add"/></Button>
  <Button x:Name="Out" Width="40" Height="40" Padding="0" ToolTipService.ToolTip="Zoom out (-)" AutomationProperties.Name="Zoom out"><SymbolIcon Symbol="Remove"/></Button>
  <Button x:Name="Help" Width="40" Height="40" Padding="0" ToolTipService.ToolTip="Keyboard shortcuts (?)" AutomationProperties.Name="Keyboard shortcuts"><SymbolIcon Symbol="Help"/></Button>
</StackPanel>)xaml";

/// One row of the lists: two lines at the left, a value and a badge at the right.
constexpr wchar_t ROW_XAML[] = LR"xaml(
<Grid xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" Background="Transparent" Padding="0,6" ColumnSpacing="8">
  <Grid.ColumnDefinitions><ColumnDefinition Width="*"/><ColumnDefinition Width="Auto"/></Grid.ColumnDefinitions>
  <StackPanel>
    <TextBlock x:Name="A" FontWeight="SemiBold" TextTrimming="CharacterEllipsis"/>
    <TextBlock x:Name="B" Foreground="{ThemeResource TextFillColorSecondaryBrush}" Style="{StaticResource CaptionTextBlockStyle}" TextWrapping="Wrap"/>
  </StackPanel>
  <StackPanel Grid.Column="1">
    <TextBlock x:Name="C" HorizontalAlignment="Right" TextAlignment="Right" TextWrapping="Wrap" MaxWidth="200" Foreground="{ThemeResource TextFillColorSecondaryBrush}"/>
    <TextBlock x:Name="D" HorizontalAlignment="Right" TextAlignment="Right" TextWrapping="Wrap" MaxWidth="140" Style="{StaticResource CaptionTextBlockStyle}"/>
  </StackPanel>
</Grid>)xaml";

/// What is under the pointer. Its parts are filled in by `show_hover`.
constexpr wchar_t HOVER_XAML[] = LR"xaml(
<Border xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" MaxWidth="272"
      Background="{ThemeResource ApplicationPageBackgroundThemeBrush}" BorderBrush="{ThemeResource CardStrokeColorDefaultBrush}" BorderThickness="1" Padding="10">
  <StackPanel Spacing="4">
    <Border Visibility="Collapsed"><Image x:Name="Photo" Width="250" Height="140" Stretch="UniformToFill"/></Border>
    <TextBlock x:Name="Credit" FontSize="10" Foreground="{ThemeResource TextFillColorSecondaryBrush}"/>
    <StackPanel Orientation="Horizontal" Spacing="8">
      <Border Background="White" CornerRadius="4" Padding="2" Width="24" Height="24" Visibility="Collapsed"><Image x:Name="Logo" Stretch="Uniform"/></Border>
      <TextBlock x:Name="Title" Style="{StaticResource BodyStrongTextBlockStyle}" VerticalAlignment="Center"/>
    </StackPanel>
    <StackPanel x:Name="Lines"/>
    <ProgressBar x:Name="Progress" Maximum="1" MinWidth="200"/>
  </StackPanel>
</Border>)xaml";

/// The colours of the map's speed limits.
constexpr wchar_t KEY_XAML[] = LR"xaml(
<Border xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
      Background="{ThemeResource ApplicationPageBackgroundThemeBrush}" Padding="12,6">
  <StackPanel x:Name="Bands" Orientation="Horizontal" Spacing="10"/>
</Border>)xaml";

template <class T>
T find(FrameworkElement const& root, std::wstring_view name) {
    return root.FindName(name).as<T>();
}

Visibility visible(bool on) { return on ? Visibility::Visible : Visibility::Collapsed; }

/// `#rrggbb`.
Media::SolidColorBrush colour(hstring const& hex) {
    auto n = hex.size() == 7 ? wcstoul(hex.c_str() + 1, nullptr, 16) : 0x808080ul;
    return Media::SolidColorBrush(winrt::Windows::UI::Color{255, static_cast<uint8_t>(n >> 16), static_cast<uint8_t>(n >> 8), static_cast<uint8_t>(n)});
}

void put(TextBlock const& block, hstring const& text) {
    if (block.Text() != text) block.Text(text);
    auto shown = text.empty() ? Visibility::Collapsed : Visibility::Visible;
    if (block.Visibility() != shown) block.Visibility(shown);
}

struct Row {
    FrameworkElement root{nullptr};
    TextBlock a{nullptr}, b{nullptr}, c{nullptr}, d{nullptr};

    Row() {
        root = Markup::XamlReader::Load(ROW_XAML).as<FrameworkElement>();
        a = find<TextBlock>(root, L"A");
        b = find<TextBlock>(root, L"B");
        c = find<TextBlock>(root, L"C");
        d = find<TextBlock>(root, L"D");
    }
    void set(hstring const& title, hstring const& sub, hstring const& value, hstring const& extra) {
        put(a, title);
        put(b, sub);
        put(c, value);
        put(d, extra);
    }
};

/// A tone's colour, from the system's theme.
void paint(TextBlock const& block, hstring const& tone) {
    auto name = tone == L"good" ? L"SystemFillColorSuccessBrush" : tone == L"warn" ? L"SystemFillColorCautionBrush" : tone == L"bad" ? L"SystemFillColorCriticalBrush" : L"TextFillColorSecondaryBrush";
    if (auto brush = Application::Current().Resources().TryLookup(box_value(name))) block.Foreground(brush.as<Media::Brush>());
}

/// Shows or hides a picture, with the frame round it if it has one.
void frame(Image const& image, bool on) {
    image.Visibility(visible(on));
    if (auto border = image.Parent().try_as<Border>()) border.Visibility(visible(on));
}

/// Puts the picture at `url` into `image`. Asked for here because the photos' hosts refuse XAML's
/// own request, which does not say who asks (crates/backend/src/images.rs).
fire_and_forget load(Image image, hstring url) {
    std::string type;
    try {
        Media::Imaging::BitmapImage source;
        image.Source(source);
        winrt::Windows::Web::Http::HttpClient client;
        client.DefaultRequestHeaders().TryAppendWithoutValidation(L"User-Agent", L"RustRadar (+https://github.com/felixgoff/RustRadar)");
        auto answer = co_await client.GetAsync(winrt::Windows::Foundation::Uri(url));
        answer.EnsureSuccessStatusCode();
        if (auto media = answer.Content().Headers().ContentType()) type = to_string(media.MediaType());
        auto bytes = co_await answer.Content().ReadAsBufferAsync();
        winrt::Windows::Storage::Streams::InMemoryRandomAccessStream stream;
        co_await stream.WriteAsync(bytes);
        stream.Seek(0);
        winrt::Windows::Foundation::IAsyncAction shown;
        {
            Context context;  // not the caller's any more
            shown = source.SetSourceAsync(stream);
        }
        co_await shown;
        co_return;
    } catch (hresult_error const& e) {
        log(("photo (" + type + "): " + to_string(e.message())).c_str());
    } catch (...) {
        log("photo: failed");
    }
    try {
        frame(image, false);  // no gap where it would be
    } catch (...) {
    }
}

/// Shows the picture at `url` in `image`, or nothing when it is empty; `now` is the one it has.
void picture(Image const& image, hstring const& url, hstring& now) {
    if (url == now) return;
    now = url;
    frame(image, !url.empty());
    if (!url.empty()) load(image, url);
}

/// Small grey text.
TextBlock remark(hstring const& text) {
    TextBlock block;
    block.Text(text);
    block.FontSize(12);
    block.TextWrapping(TextWrapping::Wrap);
    paint(block, {});
    return block;
}

TextBlock heading(hstring const& text) {
    TextBlock block;
    block.Text(text);
    block.FontWeight({600});
    block.Margin({0, 12, 0, 0});
    return block;
}

// ---- the interface ------------------------------------------------------------------------------

struct Host {
    HWND window{};
    Send to_rust{};
    winrt::Microsoft::UI::Dispatching::DispatcherQueueController queue{nullptr};
    Application app{nullptr};
    Hosting::WindowsXamlManager xaml{nullptr};
    DesktopWindowXamlSource pane_source{nullptr}, buttons_source{nullptr}, key_source{nullptr}, hover_source{nullptr};
    FrameworkElement pane{nullptr}, buttons{nullptr}, key{nullptr}, hover{nullptr};

    bool busy = false;  // controls are being set from the document: their events are not the user's
    bool options = false;
    std::vector<hstring> list_ids, result_ids, sort_ids, mode_ids, tab_ids;
    std::vector<Row> rows;
    std::wstring results_shape, sort_shape, facts_shape, items_shape, notices_shape, key_shape, hover_shape;
    hstring logo, hover_photo, hover_logo;
    double focus = 0;
    std::vector<Row> facts;
    std::vector<std::function<void(JsonObject const&)>> item_updates;
    JsonObject last{nullptr};

    /// The altitude chart's parts, made with the details, and where its points stand.
    struct Chart {
        struct Point {
            double x, y;
            hstring text;
        };
        TextBlock reading{nullptr};
        Canvas plot{nullptr};
        Shapes::Line mark{nullptr};
        Expander table{nullptr};
        DropDownButton save{nullptr};
        std::vector<Point> points;
        hstring zone;
        std::wstring shape;
    } chart;

    // -- commands

    void send(std::wstring_view what, hstring const& id = {}, std::wstring_view key = {}, JsonValue const& value = nullptr) {
        JsonObject command;
        command.Insert(L"do", JsonValue::CreateStringValue(what));
        if (!id.empty()) command.Insert(L"id", JsonValue::CreateStringValue(id));
        if (value) command.Insert(key, value);
        to_rust(to_string(command.Stringify()).c_str());
    }

    void on_click(FrameworkElement const& root, std::wstring_view name, std::function<void()> then) {
        find<Primitives::ButtonBase>(root, name).Click([then](auto&&, auto&&) { then(); });
    }

    // -- start

    void start() {
        queue = winrt::Microsoft::UI::Dispatching::DispatcherQueueController::CreateOnCurrentThread();
        app = make<App>();
        xaml = Hosting::WindowsXamlManager::InitializeForCurrentThread();
        app.Resources().MergedDictionaries().Append(XamlControlsResources());

        pane = Markup::XamlReader::Load(PANE_XAML).as<FrameworkElement>();
        buttons = Markup::XamlReader::Load(BUTTONS_XAML).as<FrameworkElement>();
        auto id = winrt::Microsoft::UI::GetWindowIdFromWindow(window);
        key = Markup::XamlReader::Load(KEY_XAML).as<FrameworkElement>();
        hover = Markup::XamlReader::Load(HOVER_XAML).as<FrameworkElement>();
        for (auto [source, content] : {std::pair{&key_source, &key}, std::pair{&pane_source, &pane}, std::pair{&buttons_source, &buttons}, std::pair{&hover_source, &hover}}) {
            *source = DesktopWindowXamlSource();
            source->Initialize(id);
            source->Content(content->as<UIElement>());
        }
        // the mouse goes through these to the map
        for (auto const& source : {key_source, hover_source}) {
            source.SiteBridge().Disable();
            source.SiteBridge().Hide();
        }
        wire();
        layout();
        check_bool(SetWindowSubclass(window, &Host::window_proc, 1, reinterpret_cast<DWORD_PTR>(this)));
    }

    void wire() {
        auto search = find<AutoSuggestBox>(pane, L"Search");
        search.TextChanged([this](AutoSuggestBox const& box, AutoSuggestBoxTextChangedEventArgs const& args) {
            if (args.Reason() != AutoSuggestionBoxTextChangeReason::UserInput) return;
            if (box.Text().empty()) send(L"clearSearch");
            else send(L"search", {}, L"text", JsonValue::CreateStringValue(box.Text()));
        });
        search.QuerySubmitted([this](AutoSuggestBox const& box, AutoSuggestBoxQuerySubmittedEventArgs const& args) {
            uint32_t at = 0;
            if (auto chosen = args.ChosenSuggestion(); chosen && box.ItemsSource()) {
                if (!box.ItemsSource().as<winrt::Windows::Foundation::Collections::IVector<IInspectable>>().IndexOf(chosen, at)) return;
            }
            if (at >= result_ids.size()) return;
            auto id = result_ids[at];
            box.Text(L"");
            box.IsSuggestionListOpen(false);
            send(L"result", id);
        });
        find<SelectorBar>(pane, L"Modes").SelectionChanged([this](SelectorBar const& bar, auto&&) {
            uint32_t at = 0;
            if (!busy && bar.SelectedItem() && bar.Items().IndexOf(bar.SelectedItem(), at) && at < mode_ids.size()) send(L"mode", mode_ids[at]);
        });
        find<ComboBox>(pane, L"Sort").SelectionChanged([this](IInspectable const& sender, auto&&) {
            auto at = sender.as<ComboBox>().SelectedIndex();
            if (!busy && at >= 0 && at < static_cast<int>(sort_ids.size())) send(L"sort", sort_ids[at]);
        });
        auto list = find<ListView>(pane, L"List");
        list.ItemClick([this, list](auto&&, ItemClickEventArgs const& args) {
            uint32_t at = 0;
            if (list.Items().IndexOf(args.ClickedItem(), at) && at < list_ids.size()) send(L"pick", list_ids[at]);
        });
        on_click(pane, L"Retry", [this] {
            if (!last) return;
            send(!str(last, L"error").empty() ? L"retryFeed" : !str(obj(last, L"list"), L"showAll").empty() ? L"showAll" : L"retry");
        });
        on_click(pane, L"Filters", [this] { send(L"filters"); });
        on_click(pane, L"ShowAirport", [this] { send(L"showAirport"); });
        on_click(pane, L"OptionsReset", [this] { send(L"press", str(obj(obj(last, L"page"), L"secondary"), L"id")); });
        find<SelectorBar>(pane, L"Tabs").SelectionChanged([this](SelectorBar const& bar, auto&&) {
            uint32_t at = 0;
            if (!busy && bar.SelectedItem() && bar.Items().IndexOf(bar.SelectedItem(), at) && at < tab_ids.size()) send(L"tab", tab_ids[at]);
        });
        pane.KeyDown([this](auto&&, Input::KeyRoutedEventArgs const& args) {
            if (args.Key() == winrt::Windows::System::VirtualKey::Escape && last && (options || obj(last, L"page"))) close_options();
        });
        on_click(pane, L"Close", [this] { send(L"close"); });
        on_click(pane, L"Follow", [this] { send(L"follow"); });
        on_click(pane, L"Reload", [this] { send(L"reload"); });
        on_click(pane, L"OptionsClose", [this] { close_options(); });
        on_click(buttons, L"Layers", [this] {
            auto page = last ? obj(last, L"page") : nullptr;
            if (page) send(L"closePage", str(page, L"id"));
            show_options(page || !options);
        });
        on_click(buttons, L"Tilt", [this] { send(L"tilt"); });
        on_click(buttons, L"North", [this] { send(L"north"); });
        on_click(buttons, L"In", [this] { send(L"zoom", {}, L"value", JsonValue::CreateNumberValue(1)); });
        on_click(buttons, L"Out", [this] { send(L"zoom", {}, L"value", JsonValue::CreateNumberValue(-1)); });
        on_click(buttons, L"Help", [this] { send(L"help"); });
    }

    void show_options(bool on) {
        Context context;  // a button's click, not Rust's call
        options = on;
        if (last) show(last);
    }

    /// Closes the open page, which leaves the settings it came from, or the settings.
    void close_options() {
        if (auto page = last ? obj(last, L"page") : nullptr) send(L"closePage", str(page, L"id"));
        else show_options(false);
    }

    // -- where things are

    void layout() {
        RECT r{};
        GetClientRect(window, &r);
        auto scale = GetDpiForWindow(window) / 96.0;
        auto px = [scale](double v) { return static_cast<int32_t>(v * scale + 0.5); };
        if (r.right <= 0 || r.bottom <= 0) return;
        pane_source.SiteBridge().MoveAndResize({0, 0, px(PANE), r.bottom});
        buttons_source.SiteBridge().MoveAndResize({r.right - px(BUTTONS + 16), r.bottom - px(BUTTONS_H + 28), px(BUTTONS), px(BUTTONS_H)});
        auto size = measure(key);
        auto left = px(PANE) + (r.right - px(PANE) - px(size.Width)) / 2;
        key_source.SiteBridge().MoveAndResize({left, r.bottom - px(size.Height) - px(16), px(size.Width), px(size.Height)});
    }

    static winrt::Windows::Foundation::Size measure(FrameworkElement const& content) {
        content.Measure({100000, 100000});
        auto size = content.DesiredSize();
        return {(std::max)(size.Width, 1.0f), (std::max)(size.Height, 1.0f)};
    }

    static LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM w, LPARAM l, UINT_PTR, DWORD_PTR self) {
        auto result = DefSubclassProc(window, message, w, l);
        try {
            if (message == WM_SIZE || message == WM_DPICHANGED) reinterpret_cast<Host*>(self)->layout();
            // a click on the map takes the keyboard back from the islands
            if (message == WM_LBUTTONDOWN && GetFocus() != window) SetFocus(window);
        } catch (...) {
        }
        return result;
    }

    // -- the document on screen

    void show(JsonObject const& doc) {
        last = doc;
        busy = true;
        auto detail = obj(doc, L"detail");
        auto over = options || obj(doc, L"page");
        find<Grid>(pane, L"Options").Visibility(visible(over));
        find<Grid>(pane, L"Detail").Visibility(visible(!over && detail));
        find<Grid>(pane, L"Browse").Visibility(visible(!over && !detail));
        show_notices(arr(doc, L"notices"));
        show_key(obj(doc, L"speeds"));
        put(find<TextBlock>(pane, L"Credits"), str(doc, L"credits"));
        find<Button>(buttons, L"Tilt").Content(box_value(flag(doc, L"tilted") ? L"2D" : L"3D"));
        find<Media::RotateTransform>(buttons, L"Turn").Angle(-num(doc, L"bearing"));
        if (over) show_items(doc);
        else if (detail) show_detail(detail);
        else show_browse(doc);
        busy = false;
        #ifdef DEBUG
        rehearse(doc);
        #endif
    }

    /// Puts choices into a bar of tabs and picks the one that is `current`.
    static void fill_bar(SelectorBar const& bar, std::vector<JsonObject> const& all, hstring const& current, std::vector<hstring>& ids) {
        if (ids.size() != all.size()) {
            bar.Items().Clear();
            ids.clear();
            for (auto const& one : all) {
                SelectorBarItem item;
                item.Text(str(one, L"title"));
                bar.Items().Append(item);
                ids.push_back(str(one, L"id"));
            }
        }
        for (uint32_t i = 0; i < ids.size(); ++i)
            if (ids[i] == current && bar.SelectedItem() != bar.Items().GetAt(i)) bar.SelectedItem(bar.Items().GetAt(i));
    }

    /// An update, a map that stopped.
    void show_notices(std::vector<JsonObject> const& notices) {
        std::wstring shape;
        for (auto const& n : notices) shape += n.Stringify() + L"\n";
        if (shape == notices_shape) return;
        notices_shape = shape;
        auto into = find<StackPanel>(pane, L"Notices");
        into.Children().Clear();
        for (auto const& n : notices) {
            InfoBar bar;
            bar.Title(str(n, L"title"));
            bar.Message(str(n, L"text"));
            bar.Severity(str(n, L"tone") == L"bad" ? InfoBarSeverity::Error : InfoBarSeverity::Success);
            auto item = obj(n, L"button");
            Button act;
            act.Content(box_value(str(item, L"title")));
            act.IsEnabled(flag(item, L"enabled"));
            act.Click([this, id = str(item, L"id")](auto&&, auto&&) { send(L"press", id); });
            bar.ActionButton(act);
            if (auto text = str(n, L"copy"); !text.empty()) {
                Button copy;
                copy.Content(box_value(str(n, L"copyTitle")));
                copy.Margin({0, 0, 0, 12});
                copy.Click([text](auto&&, auto&&) {
                    winrt::Windows::ApplicationModel::DataTransfer::DataPackage package;
                    package.SetText(text);
                    winrt::Windows::ApplicationModel::DataTransfer::Clipboard::SetContent(package);
                });
                bar.Content(copy);
            }
            auto close = str(n, L"close");
            bar.IsClosable(!close.empty());
            bar.CloseButtonClick([this, close](auto&&, auto&&) { send(L"press", close); });
            bar.IsOpen(true);
            into.Children().Append(bar);
        }
    }

    void show_key(JsonObject const& speeds) {
        std::wstring shape = speeds ? std::wstring(speeds.Stringify()) : std::wstring{};
        if (shape == key_shape) return;
        key_shape = shape;
        if (!speeds) return key_source.SiteBridge().Hide();
        auto into = find<StackPanel>(key, L"Bands");
        into.Children().Clear();
        for (auto const& band : arr(speeds, L"bands")) {
            StackPanel one;
            one.Spacing(3);
            Border bar;
            bar.Width(26);
            bar.Height(4);
            bar.CornerRadius({2, 2, 2, 2});
            bar.Background(colour(str(band, L"color")));
            auto text = remark(str(band, L"text"));
            text.HorizontalAlignment(HorizontalAlignment::Center);
            one.Children().Append(bar);
            one.Children().Append(text);
            into.Children().Append(one);
        }
        auto unit = remark(str(speeds, L"unit"));
        unit.VerticalAlignment(VerticalAlignment::Bottom);
        into.Children().Append(unit);
        key_source.SiteBridge().Show();
        layout();
    }

    /// The card beside the pointer, on its other side where it would leave the window.
    void show_hover(JsonObject const& card) {
        #ifdef DEBUG
        if (posing && !card) return;
        #endif
        auto bridge = hover_source.SiteBridge();
        if (!card) {
            hover_shape.clear();
            return bridge.Hide();
        }
        std::wstring shape{str(card, L"title") + str(card, L"photo") + str(card, L"logo")};
        auto lines = arr(card, L"lines");
        for (auto const& line : lines) shape += L"\n" + str(line, L"text");
        auto fresh = hover_shape.empty();
        if (shape != hover_shape) {
            hover_shape = shape;
            put(find<TextBlock>(hover, L"Title"), str(card, L"title"));
            put(find<TextBlock>(hover, L"Credit"), str(card, L"credit"));
            picture(find<Image>(hover, L"Photo"), str(card, L"photo"), hover_photo);
            picture(find<Image>(hover, L"Logo"), str(card, L"logo"), hover_logo);
            auto into = find<StackPanel>(hover, L"Lines");
            into.Children().Clear();
            for (auto const& line : lines) {
                auto text = remark(str(line, L"text"));
                paint(text, str(line, L"tone"));
                into.Children().Append(text);
            }
        }
        auto bar = find<ProgressBar>(hover, L"Progress");
        auto progress = card.TryLookup(L"progress");
        auto known = progress && progress.ValueType() == JsonValueType::Number;
        bar.Visibility(visible(known));
        if (known) bar.Value(progress.GetNumber());

        RECT r{};
        GetClientRect(window, &r);
        auto scale = GetDpiForWindow(window) / 96.0;
        auto size = measure(hover);
        auto start = [scale](double at, double length, double room) {
            auto from = at + 16 + length <= room / scale - 8 ? at + 16 : (std::max)(8.0, at - 16 - length);
            return static_cast<int32_t>(from * scale + 0.5);
        };
        bridge.MoveAndResize({start(num(card, L"x"), size.Width, r.right), start(num(card, L"y"), size.Height, r.bottom), static_cast<int32_t>(size.Width * scale + 0.99), static_cast<int32_t>(size.Height * scale + 0.99)});
        if (fresh) bridge.Show();
    }

    void show_browse(JsonObject const& doc) {
        fill_bar(find<SelectorBar>(pane, L"Modes"), arr(doc, L"modes"), str(doc, L"mode"), mode_ids);
        auto filters = static_cast<int>(num(doc, L"filters"));
        put(find<TextBlock>(pane, L"FilterCount"), filters > 0 ? to_hstring(filters) : hstring{});

        auto searched = obj(doc, L"search");
        auto search = find<AutoSuggestBox>(pane, L"Search");
        search.PlaceholderText(str(searched, L"placeholder"));
        auto focused = search.FocusState() != FocusState::Unfocused;
        if (num(searched, L"focus") > focus) {
            focus = num(searched, L"focus");
            search.Focus(FocusState::Keyboard);
        }
        if (!focused && search.Text() != str(searched, L"query")) search.Text(str(searched, L"query"));
        auto results = arr(searched, L"results");
        std::wstring shape;
        for (auto const& r : results) shape += str(r, L"id") + L"\n" + str(r, L"subtitle") + L"\n";
        if (shape != results_shape) {
            results_shape = shape;
            result_ids.clear();
            auto items = single_threaded_observable_vector<IInspectable>();
            for (auto const& r : results) {
                Row row;
                row.set(str(r, L"title"), str(r, L"subtitle"), {}, {});
                AutomationProperties::SetName(row.root, str(r, L"title") + L", " + str(r, L"subtitle"));
                items.Append(row.root);
                result_ids.push_back(str(r, L"id"));
            }
            search.ItemsSource(items);
            search.IsSuggestionListOpen(!results.empty());
        }

        auto listed = obj(doc, L"list");
        auto phase = str(listed, L"phase");
        auto title = str(listed, L"title");
        if (phase == L"rows") title = title + L"  " + to_hstring(static_cast<int>(num(listed, L"total")));
        put(find<TextBlock>(pane, L"ListTitle"), title);
        show_sort(obj(listed, L"sort"));

        auto list = find<ListView>(pane, L"List");
        auto items = arr(listed, L"rows");
        while (rows.size() > items.size()) {
            list.Items().RemoveAtEnd();
            rows.pop_back();
        }
        list_ids.clear();
        int selected = -1;
        for (size_t i = 0; i < items.size(); ++i) {
            auto const& item = items[i];
            if (i == rows.size()) {
                rows.emplace_back();
                // highlighted on the map
                rows[i].root.PointerEntered([this, i](auto&&, auto&&) {
                    if (i < list_ids.size()) send(L"hover", list_ids[i]);
                });
                rows[i].root.PointerExited([this](auto&&, auto&&) { send(L"hover"); });
                list.Items().Append(rows[i].root);
            }
            auto badge = obj(item, L"badge");
            rows[i].set(str(item, L"title"), str(item, L"subtitle"), str(item, L"value"), badge ? str(badge, L"text") : hstring{});
            if (badge) paint(rows[i].d, str(badge, L"tone"));
            AutomationProperties::SetName(rows[i].root, str(item, L"title") + L", " + str(item, L"subtitle") + L", " + str(item, L"value"));
            list_ids.push_back(str(item, L"id"));
            if (flag(item, L"selected")) selected = static_cast<int>(i);
        }
        if (list.SelectedIndex() != selected) list.SelectedIndex(selected);

        auto error = str(doc, L"error");
        auto loading = phase == L"loading" && error.empty();
        find<StackPanel>(pane, L"Status").Visibility(visible(phase != L"rows" || !error.empty()));
        auto ring = find<ProgressRing>(pane, L"Loading");
        ring.IsActive(loading);
        ring.Visibility(loading ? Visibility::Visible : Visibility::Collapsed);
        put(find<TextBlock>(pane, L"Message"), error.empty() ? str(listed, L"message") : error);
        auto all = str(listed, L"showAll");
        auto retry = find<Button>(pane, L"Retry");
        retry.Content(box_value(error.empty() && !all.empty() ? all : hstring(L"Try again")));
        retry.Visibility(visible(!error.empty() || !all.empty() || (phase == L"failed" && flag(listed, L"canRetry"))));
    }

    void show_sort(JsonObject const& sort) {
        auto box = find<ComboBox>(pane, L"Sort");
        box.Visibility(sort ? Visibility::Visible : Visibility::Collapsed);
        if (sort) fill(box, sort, sort_shape, sort_ids);
    }

    /// Puts a choice's options and value into a drop-down.
    static void fill(ComboBox const& box, JsonObject const& choice, std::wstring& shape, std::vector<hstring>& ids) {
        std::wstring now;
        auto options = arr(choice, L"options");
        for (auto const& o : options) now += str(o, L"id") + L"\n";
        if (now != shape) {
            shape = now;
            ids.clear();
            box.Items().Clear();
            for (auto const& o : options) {
                box.Items().Append(box_value(str(o, L"title")));
                ids.push_back(str(o, L"id"));
            }
        }
        AutomationProperties::SetName(box, str(choice, L"title"));
        for (size_t i = 0; i < ids.size(); ++i)
            if (ids[i] == str(choice, L"value") && box.SelectedIndex() != static_cast<int>(i)) box.SelectedIndex(static_cast<int>(i));
    }

    // -- details

    /// A line of the details: what it says, and the command a click on it sends.
    struct Fact {
        hstring label, note, value, extra, tone, command, id;
        bool dim = false;
        hstring url;
        JsonObject swatch{nullptr};
    };

    void show_detail(JsonObject const& detail) {
        put(find<TextBlock>(pane, L"Title"), str(detail, L"title"));
        put(find<TextBlock>(pane, L"Subtitle"), str(detail, L"subtitle"));
        hstring badges;
        for (auto const& badge : arr(detail, L"badges")) badges = badges + (badges.empty() ? L"" : L" · ") + str(badge, L"text");
        auto said = find<TextBlock>(pane, L"Badges");
        put(said, badges);
        if (auto all = arr(detail, L"badges"); !all.empty()) paint(said, str(all.back(), L"tone"));  // the last is the gravest
        auto follow = find<Primitives::ToggleButton>(pane, L"Follow");
        follow.Visibility(detail.HasKey(L"following") ? Visibility::Visible : Visibility::Collapsed);
        follow.IsChecked(flag(detail, L"following"));
        auto reload = find<Button>(pane, L"Reload");
        reload.Visibility(flag(detail, L"canReload") ? Visibility::Visible : Visibility::Collapsed);
        reload.IsEnabled(!flag(detail, L"reloading"));
        auto link = find<HyperlinkButton>(pane, L"Link");
        auto to = obj(detail, L"link");
        link.Visibility(to ? Visibility::Visible : Visibility::Collapsed);
        if (to) {
            link.Content(box_value(str(to, L"title")));
            link.NavigateUri(winrt::Windows::Foundation::Uri(str(to, L"url")));
        }

        find<Button>(pane, L"ShowAirport").Visibility(visible(flag(detail, L"canShow")));
        picture(find<Image>(pane, L"Logo"), str(detail, L"logo"), logo);
        auto tabs = arr(detail, L"tabs");
        auto tab = str(detail, L"tab");
        auto bar = find<SelectorBar>(pane, L"Tabs");
        bar.Visibility(visible(!tabs.empty()));
        if (!tabs.empty()) fill_bar(bar, tabs, tab, tab_ids);

        // what is shown, section by section; the controls are made again only when its shape changes
        std::vector<std::pair<hstring, std::vector<Fact>>> sections;
        std::vector<Fact> route;
        for (auto end : {L"origin", L"destination"})
            if (auto o = obj(detail, end); tab.empty() && o && !str(o, L"code").empty()) {
                auto time = str(o, L"time");
                route.push_back({str(o, L"code"), str(o, L"city"), time.empty() ? hstring{} : str(o, L"label") + L" " + time, str(o, L"note"), str(o, L"tone"), hstring(end), {}});
            }
        auto progress = tab.empty() ? obj(detail, L"progress") : JsonObject{nullptr};
        if (!route.empty()) sections.push_back({L"Route", route});
        for (auto const& section : arr(detail, L"sections")) {
            std::vector<Fact> lines;
            for (auto const& r : arr(section, L"rows")) lines.push_back({str(r, L"label"), str(r, L"note"), str(r, L"value"), {}, str(r, L"tone"), str(r, L"do"), str(r, L"id"), flag(r, L"dim"), str(r, L"url"), obj(r, L"swatch")});
            if (auto note = str(section, L"note"); !note.empty()) lines.push_back({{}, note});
            if (!lines.empty()) sections.push_back({str(section, L"title"), lines});
        }
        auto board = obj(detail, L"board");
        if (board) {
            std::vector<Fact> lines;
            for (auto const& r : arr(board, L"rows")) {
                auto on = flag(r, L"enabled");
                auto note = str(r, L"subtitle") + (str(r, L"note").empty() ? hstring{} : L"\n" + str(r, L"note"));
                lines.push_back({str(r, L"time") + L"  " + str(r, L"title"), note, str(r, L"day"), str(r, L"status"), str(r, L"tone"), on ? L"boardPick" : L"", str(r, L"id")});
            }
            auto phase = str(board, L"phase");
            if (phase == L"loading") lines.push_back({L"Loading…"});
            if (phase == L"empty") lines.push_back({L"No flights listed."});
            if (phase == L"failed") lines.push_back({L"Couldn't load the board. Try again", {}, {}, {}, {}, L"boardRetry"});
            if (flag(board, L"more")) lines.push_back({flag(board, L"busy") ? L"Loading…" : L"Show more", {}, {}, {}, {}, L"boardMore"});
            sections.push_back({str(board, L"mode") == L"arrivals" ? L"Arrivals" : L"Departures", lines});
        }

        auto photo = tab.empty() ? str(detail, L"photo") : hstring{};
        auto altitude = obj(detail, L"chart");
        std::wstring shape = std::wstring(str(detail, L"kind") + str(detail, L"id") + tab + L"\n" + photo + (progress ? L"p" : L"") + (altitude ? L"c" : L""));
        for (auto const& [title, lines] : sections) {
            shape += L"\n#" + title;
            for (auto const& line : lines) shape += L"\n" + line.command + L"|" + line.id + L"|" + line.url;
        }
        auto into = find<StackPanel>(pane, L"Facts");
        if (shape != facts_shape) {
            facts_shape = shape;
            facts.clear();
            into.Children().Clear();
            if (!photo.empty()) {
                Image image;
                load(image, photo);
                image.Stretch(Media::Stretch::UniformToFill);
                image.Height(180);
                AutomationProperties::SetName(image, L"Photo of " + str(detail, L"title"));
                into.Children().Append(image);
                Grid under;
                HyperlinkButton credit;
                credit.Content(remark(str(detail, L"photoCredit")));
                credit.Padding({0, 2, 0, 2});
                credit.MaxWidth(200);
                credit.HorizontalAlignment(HorizontalAlignment::Left);
                if (auto page = str(detail, L"photoLink"); !page.empty()) credit.NavigateUri(winrt::Windows::Foundation::Uri(page));
                under.Children().Append(credit);
                if (auto photos = static_cast<int>(num(detail, L"photos")); photos > 1) {
                    StackPanel steps;
                    steps.Orientation(Orientation::Horizontal);
                    steps.Spacing(6);
                    steps.HorizontalAlignment(HorizontalAlignment::Right);
                    auto step = [this, &steps](wchar_t const* sign, wchar_t const* name, int by) {
                        Button button;
                        button.Content(box_value(sign));
                        button.Padding({8, 2, 8, 2});
                        AutomationProperties::SetName(button, name);
                        button.Click([this, by](auto&&, auto&&) { send(L"photo", {}, L"value", JsonValue::CreateNumberValue(by)); });
                        steps.Children().Append(button);
                    };
                    step(L"\u2039", L"Previous photo", -1);
                    auto at = remark(to_hstring(static_cast<int>(num(detail, L"photoAt"))) + L" of " + to_hstring(photos));
                    at.VerticalAlignment(VerticalAlignment::Center);
                    steps.Children().Append(at);
                    step(L"\u203A", L"Next photo", 1);
                    under.Children().Append(steps);
                }
                into.Children().Append(under);
            }
            if (altitude) make_chart(into);
            if (board) {
                RadioButtons which;
                which.MaxColumns(2);
                which.Items().Append(box_value(L"Departures"));
                which.Items().Append(box_value(L"Arrivals"));
                which.SelectedIndex(str(board, L"mode") == L"arrivals" ? 1 : 0);
                which.SelectionChanged([this](IInspectable const& sender, auto&&) {
                    auto at = sender.as<RadioButtons>().SelectedIndex();
                    if (!busy && at >= 0) send(L"boardMode", at == 1 ? L"arrivals" : L"departures");
                });
                into.Children().Append(which);
            }
            for (auto const& [title, lines] : sections) {
                into.Children().Append(heading(title));
                for (auto const& line : lines) {
                    Row row;
                    if (line.swatch) into.Children().Append(swatch(line.swatch));
                    if (!line.url.empty()) {
                        HyperlinkButton button;
                        button.Content(row.root);
                        button.NavigateUri(winrt::Windows::Foundation::Uri(line.url));
                        into.Children().Append(button);
                    } else if (line.command.empty()) {
                        into.Children().Append(row.root);
                    } else {
                        Button button;
                        button.Content(row.root);
                        button.HorizontalAlignment(HorizontalAlignment::Stretch);
                        button.HorizontalContentAlignment(HorizontalAlignment::Stretch);
                        button.Click([this, command = line.command, id = line.id](auto&&, auto&&) { send(command, id); });
                        into.Children().Append(button);
                    }
                    facts.push_back(row);
                }
                if (progress && title == L"Route") {
                    ProgressBar bar;
                    bar.Name(L"Progress");
                    bar.Maximum(1);
                    into.Children().Append(bar);
                    facts.emplace_back();
                    into.Children().Append(facts.back().root);
                }
            }
        }
        if (altitude) show_chart(altitude);
        size_t at = 0;
        for (auto const& [title, lines] : sections) {
            for (auto const& line : lines) {
                auto& row = facts[at++];
                row.set(line.label, line.note, line.value, line.extra);
                paint(line.extra.empty() ? row.c : row.d, line.tone);
                row.root.Opacity(line.dim ? 0.55 : 1.0);
                AutomationProperties::SetName(row.root, line.label + L" " + line.value + L" " + line.extra + (line.label.empty() ? line.note : hstring{}));
            }
            if (progress && title == L"Route") {
                facts[at++].set({}, str(progress, L"text"), {}, {});
                for (auto const& child : into.Children())
                    if (auto bar = child.try_as<ProgressBar>()) bar.Value(num(progress, L"value"));
            }
        }
    }

    /// The line on the map that a row explains.
    static UIElement swatch(JsonObject const& of) {
        Shapes::Line line;
        line.X1(2);
        line.X2(46);
        line.Y1(4);
        line.Y2(4);
        line.Height(8);
        line.StrokeThickness(3);
        line.HorizontalAlignment(HorizontalAlignment::Left);
        if (flag(of, L"dashed")) line.StrokeDashArray().ReplaceAll({2.0, 2.0});
        auto colors = of.GetNamedArray(L"colors");
        Media::LinearGradientBrush brush;
        brush.MappingMode(Media::BrushMappingMode::Absolute);
        brush.StartPoint({2, 0});
        brush.EndPoint({46, 0});
        for (uint32_t i = 0; i < colors.Size(); ++i) {
            Media::GradientStop stop;
            stop.Color(colour(colors.GetStringAt(i)).Color());
            stop.Offset(colors.Size() > 1 ? static_cast<double>(i) / (colors.Size() - 1) : 0.0);
            brush.GradientStops().Append(stop);
        }
        line.Stroke(brush);
        return line;
    }

    // -- the altitude over the flight

    static constexpr double CHART_W = PANE - 32, CHART_H = 156, CHART_LEFT = 44, CHART_TOP = 6, CHART_BOTTOM = 22;

    void make_chart(StackPanel const& into) {
        chart = Chart{};
        into.Children().Append(heading(L"Altitude"));
        chart.reading = remark({});
        into.Children().Append(chart.reading);
        chart.plot = Canvas();
        chart.plot.Width(CHART_W);
        chart.plot.Height(CHART_H);
        chart.plot.HorizontalAlignment(HorizontalAlignment::Left);
        chart.plot.Background(Media::SolidColorBrush(winrt::Windows::UI::Color{0, 0, 0, 0}));  // for the pointer to land on
        chart.plot.PointerMoved([this](auto&&, Input::PointerRoutedEventArgs const& args) {
            if (chart.points.empty() || !chart.mark) return;
            auto x = static_cast<double>(args.GetCurrentPoint(chart.plot).Position().X);
            auto const& near_ = *std::min_element(chart.points.begin(), chart.points.end(), [x](auto const& a, auto const& b) { return std::abs(a.x - x) < std::abs(b.x - x); });
            chart.reading.Text(near_.text);
            chart.mark.X1(near_.x);
            chart.mark.X2(near_.x);
            chart.mark.Visibility(Visibility::Visible);
        });
        chart.plot.PointerExited([this](auto&&, auto&&) {
            chart.reading.Text(chart.zone);
            if (chart.mark) chart.mark.Visibility(Visibility::Collapsed);
        });
        into.Children().Append(chart.plot);
        chart.table = Expander();
        chart.table.Header(box_value(L"Table"));
        chart.table.HorizontalAlignment(HorizontalAlignment::Stretch);
        chart.table.HorizontalContentAlignment(HorizontalAlignment::Stretch);
        into.Children().Append(chart.table);
        chart.save = DropDownButton();
        into.Children().Append(chart.save);
    }

    void show_chart(JsonObject const& now) {
        auto save = obj(now, L"export");
        chart.save.Visibility(visible(!!save));
        if (save) {
            chart.save.Content(box_value(str(save, L"title")));
            chart.save.IsEnabled(flag(save, L"enabled"));
            ToolTipService::SetToolTip(chart.save, box_value(str(save, L"hint")));
            if (!chart.save.Flyout()) {
                MenuFlyout menu;
                for (auto const& format : arr(save, L"formats")) {
                    MenuFlyoutItem item;
                    item.Text(str(format, L"title") + L" \u2013 " + str(format, L"hint"));
                    item.Click([this, id = str(format, L"id")](auto&&, auto&&) { send(L"export", id); });
                    menu.Items().Append(item);
                }
                chart.save.Flyout(menu);
            }
        }
        auto points = arr(now, L"points");
        std::wstring shape = L"-" + std::to_wstring(points.size()) + (points.empty() ? L"" : std::wstring(points.back().Stringify()));
        if (shape == chart.shape) return;
        chart.shape = shape;
        chart.points.clear();
        chart.zone = points.empty() ? str(now, L"empty") : str(now, L"zone");
        chart.reading.Text(chart.zone);
        chart.plot.Visibility(visible(!points.empty()));
        chart.table.Visibility(visible(!points.empty()));
        auto into = chart.plot.Children();
        into.Clear();
        if (points.empty()) return;
        AutomationProperties::SetName(chart.plot, str(now, L"summary"));

        auto from = num(points.front(), L"t"), span = (std::max)(num(points.back(), L"t") - from, 1.0), top = (std::max)(num(now, L"top"), 1.0);
        auto low = CHART_H - CHART_BOTTOM;
        auto x = [&](double t) { return CHART_LEFT + (t - from) / span * (CHART_W - CHART_LEFT - 4); };
        auto y = [&](double altitude) { return low - altitude / top * (low - CHART_TOP); };
        auto accent = Application::Current().Resources().Lookup(box_value(L"AccentFillColorDefaultBrush")).as<Media::Brush>();
        auto quiet = Application::Current().Resources().Lookup(box_value(L"DividerStrokeColorDefaultBrush")).as<Media::Brush>();
        auto line = [&](double x1, double y1, double x2, double y2, Media::Brush const& brush) {
            Shapes::Line one;
            one.X1(x1);
            one.Y1(y1);
            one.X2(x2);
            one.Y2(y2);
            one.Stroke(brush);
            into.Append(one);
            return one;
        };
        auto label = [&](hstring const& text, double left, double above, TextAlignment align) {
            auto block = remark(text);
            block.FontSize(10);
            block.Width(CHART_LEFT - 6);
            block.TextAlignment(align);
            Canvas::SetLeft(block, left);
            Canvas::SetTop(block, above);
            into.Append(block);
        };
        for (auto const& tick : arr(now, L"yTicks")) {
            auto at = y(num(tick, L"at"));
            line(CHART_LEFT, at, CHART_W - 4, at, quiet);
            label(str(tick, L"text"), 0, at - 7, TextAlignment::Right);
        }
        for (auto const& tick : arr(now, L"xTicks")) label(str(tick, L"text"), x(num(tick, L"at")) - (CHART_LEFT - 6) / 2, low + 4, TextAlignment::Center);
        Media::PointCollection path, area;
        area.Append({static_cast<float>(x(from)), static_cast<float>(low)});
        for (auto const& p : points) {
            winrt::Windows::Foundation::Point at{static_cast<float>(x(num(p, L"t"))), static_cast<float>(y(num(p, L"altitude")))};
            path.Append(at);
            area.Append(at);
            chart.points.push_back({at.X, at.Y, str(p, L"text")});
        }
        area.Append({static_cast<float>(x(from + span)), static_cast<float>(low)});
        Shapes::Polygon fill_;
        fill_.Points(area);
        fill_.Fill(accent);
        fill_.Opacity(0.2);
        into.Append(fill_);
        Shapes::Polyline curve;
        curve.Points(path);
        curve.Stroke(accent);
        curve.StrokeThickness(2);
        into.Append(curve);
        chart.mark = line(0, CHART_TOP, 0, low, accent);
        chart.mark.Visibility(Visibility::Collapsed);

        Grid table;
        table.ColumnSpacing(12);
        table.RowSpacing(4);
        for (int i = 0; i < 3; ++i) table.ColumnDefinitions().Append(ColumnDefinition());
        int row = 0;
        auto fill_row = [&](JsonArray const& cells) {
            table.RowDefinitions().Append(RowDefinition());
            for (uint32_t i = 0; i < cells.Size(); ++i) {
                auto cell = remark(cells.GetStringAt(i));
                cell.TextAlignment(TextAlignment::Right);
                Grid::SetRow(cell, row);
                Grid::SetColumn(cell, static_cast<int>(i));
                table.Children().Append(cell);
            }
            ++row;
        };
        fill_row(now.GetNamedArray(L"columns"));
        for (auto const& cells : now.GetNamedArray(L"rows")) fill_row(cells.GetArray());
        chart.table.Content(table);
    }

    // -- layers and settings, and the pages, which are made of the same controls

    void show_items(JsonObject const& doc) {
        auto page = obj(doc, L"page");
        find<TextBlock>(pane, L"OptionsTitle").Text(page ? str(page, L"title") : hstring(L"Map"));
        auto reset = find<Button>(pane, L"OptionsReset");
        auto secondary = page ? obj(page, L"secondary") : nullptr;
        reset.Visibility(visible(!!secondary));
        if (secondary) {
            reset.Content(box_value(str(secondary, L"title")));
            reset.IsEnabled(flag(secondary, L"enabled"));
        }

        auto groups = arr(page ? page : doc, page ? L"groups" : L"settings");
        std::wstring shape{str(doc, L"mode") + (page ? str(page, L"id") : hstring{})};
        std::vector<JsonObject> values;  // each control's part of the document, in their order
        if (page) values.push_back(page);
        else
            for (auto const& mode : arr(doc, L"modes"))
                if (str(mode, L"id") != str(doc, L"mode")) values.push_back(mode);
        for (auto const& group : groups) {
            for (auto const& item : arr(group, L"items")) values.push_back(item);
            if (auto badge = obj(group, L"badge")) shape += L"\n+" + str(badge, L"text");
        }
        auto primary = page ? obj(page, L"primary") : nullptr;
        if (primary) values.push_back(primary);
        for (auto const& value : values) shape += L"\n" + str(value, L"id");
        if (shape != items_shape) {
            items_shape = shape;
            item_updates.clear();
            auto into = find<StackPanel>(pane, L"Items");
            into.Children().Clear();
            auto status = remark({});
            if (page) {
                auto subtitle = remark({});
                into.Children().Append(subtitle);
                item_updates.push_back([subtitle, status](JsonObject const& now) {
                    put(subtitle, str(now, L"subtitle"));
                    auto said = obj(now, L"status");
                    put(status, said ? str(said, L"text") : hstring{});
                    if (said) paint(status, str(said, L"tone"));
                });
            } else {
                into.Children().Append(heading(L"Also show"));
                for (auto const& mode : arr(doc, L"modes"))
                    if (str(mode, L"id") != str(doc, L"mode")) into.Children().Append(toggle(mode, L"alsoShow", L"shown"));
            }
            for (auto const& group : groups) {
                auto title = str(group, L"title");
                if (auto badge = obj(group, L"badge")) title = title + L" \u00B7 " + str(badge, L"text");
                if (!title.empty()) into.Children().Append(heading(title));
                for (auto const& item : arr(group, L"items")) into.Children().Append(control(item));
                if (auto note = str(group, L"note"); !note.empty()) into.Children().Append(remark(note));
                if (auto link = obj(group, L"link")) {
                    HyperlinkButton open;
                    open.Content(box_value(str(link, L"title")));
                    open.NavigateUri(winrt::Windows::Foundation::Uri(str(link, L"url")));
                    into.Children().Append(open);
                }
            }
            if (primary) {
                auto button = press(primary);
                if (auto style = Application::Current().Resources().TryLookup(box_value(L"AccentButtonStyle"))) button.Style(style.as<Style>());
                into.Children().Append(button);
            }
            into.Children().Append(status);
            status.Visibility(Visibility::Collapsed);
            if (!page) {
                Button keys;
                keys.Content(box_value(L"API keys and Flightradar24 login"));
                keys.Margin({0, 12, 0, 0});
                keys.Click([this](auto&&, auto&&) { send(L"keys"); });
                into.Children().Append(keys);
            }
        }
        for (size_t i = 0; i < values.size() && i < item_updates.size(); ++i) item_updates[i](values[i]);
    }

    /// The control for `item`; it leaves the function that keeps it up to date in `item_updates`.
    UIElement control(JsonObject const& item) {
        auto kind = str(item, L"kind");
        if (kind == L"toggle") return toggle(item, L"set", L"on");
        if (kind == L"choice") return choice(item);
        if (kind == L"text") return flag(item, L"secure") ? typed(item, PasswordBox()) : typed(item, TextBox());
        if (kind == L"tokens") return tokens(item);
        if (kind == L"checks") return checks(item);
        if (kind == L"range") return range(item);
        if (kind == L"button") return press(item);
        if (kind == L"keys") {
            Row row;
            row.set(str(item, L"title"), {}, str(item, L"keys"), {});
            row.a.FontWeight({400});
            item_updates.push_back([](JsonObject const&) {});
            return row.root;
        }
        return slider(item);
    }

    Button press(JsonObject const& item) {
        Button button;
        button.Click([this, id = str(item, L"id")](auto&&, auto&&) { send(L"press", id); });
        item_updates.push_back([button](JsonObject const& now) {
            button.Content(box_value(str(now, L"title")));
            button.IsEnabled(flag(now, L"enabled"));
        });
        return button;
    }

    /// Says that the control `id` is `value`.
    void set(hstring const& id, JsonObject const& value) {
        JsonObject command = value;
        command.Insert(L"do", JsonValue::CreateStringValue(L"set"));
        command.Insert(L"id", JsonValue::CreateStringValue(id));
        to_rust(to_string(command.Stringify()).c_str());
    }

    /// A field for text or a password. It takes the document's text only when the app itself changed
    /// it (`revision`), so an answer to an earlier key never undoes a later one.
    template <class Box>
    UIElement typed(JsonObject const& item, Box const& box) {
        auto panel = labelled(item);
        box.PlaceholderText(str(item, L"placeholder"));
        AutomationProperties::SetName(box, str(item, L"title"));
        panel.Children().Append(box);
        auto known = std::make_shared<hstring>();
        auto changed = [this, known, id = str(item, L"id")](IInspectable const& sender, auto&&) {
            auto text = text_of(sender.as<Box>());
            // these events come late, after `busy`: the text tells the user's from the app's
            if (text == *known) return;
            *known = text;
            send(L"set", id, L"value", JsonValue::CreateStringValue(text));
        };
        if constexpr (std::is_same_v<Box, PasswordBox>) box.PasswordChanged(changed);
        else box.TextChanged(changed);
        item_updates.push_back([box, known, revision = std::make_shared<double>(-1)](JsonObject const& now) {
            if (num(now, L"revision") == *revision) return;
            *revision = num(now, L"revision");
            *known = str(now, L"value");
            if constexpr (std::is_same_v<Box, PasswordBox>) box.Password(*known);
            else box.Text(*known);
        });
        return panel;
    }
    static hstring text_of(TextBox const& box) { return box.Text(); }
    static hstring text_of(PasswordBox const& box) { return box.Password(); }

    /// Codes picked one by one, with suggestions while typing.
    UIElement tokens(JsonObject const& item) {
        auto panel = labelled(item);
        auto id = str(item, L"id");
        StackPanel picked;
        picked.Spacing(4);
        AutoSuggestBox box;
        box.PlaceholderText(str(item, L"placeholder"));
        box.UpdateTextOnSelect(false);
        AutomationProperties::SetName(box, str(item, L"title"));
        auto ids = std::make_shared<std::vector<hstring>>();
        box.TextChanged([this, id](AutoSuggestBox const& sender, AutoSuggestBoxTextChangedEventArgs const& args) {
            if (args.Reason() == AutoSuggestionBoxTextChangeReason::UserInput) send(L"set", id, L"query", JsonValue::CreateStringValue(sender.Text()));
        });
        box.QuerySubmitted([this, id, ids](AutoSuggestBox const& sender, AutoSuggestBoxQuerySubmittedEventArgs const& args) {
            uint32_t at = 0;
            auto chosen = args.ChosenSuggestion();
            if (chosen && sender.ItemsSource() && sender.ItemsSource().as<winrt::Windows::Foundation::Collections::IVector<IInspectable>>().IndexOf(chosen, at) && at < ids->size()) {
                JsonObject value;
                value.Insert(L"value", JsonValue::CreateStringValue((*ids)[at]));
                value.Insert(L"on", JsonValue::CreateBooleanValue(true));
                set(id, value);
            } else {
                send(L"set", id, L"entry", JsonValue::CreateStringValue(sender.Text()));
            }
        });
        panel.Children().Append(picked);
        panel.Children().Append(box);
        item_updates.push_back([this, id, box, picked, ids, shown = std::make_shared<std::wstring>(), offered = std::make_shared<std::wstring>()](JsonObject const& now) {
            std::wstring shape;
            for (auto const& token : arr(now, L"picked")) shape += str(token, L"id") + L"\n";
            if (shape != *shown) {
                *shown = shape;
                box.Text(L"");
                picked.Children().Clear();
                for (auto const& token : arr(now, L"picked")) {
                    Button remove;
                    remove.Content(box_value(str(token, L"title") + L"  \u2715"));
                    AutomationProperties::SetName(remove, L"Remove " + str(token, L"title"));
                    remove.Click([this, id, value = str(token, L"id")](auto&&, auto&&) {
                        JsonObject off;
                        off.Insert(L"value", JsonValue::CreateStringValue(value));
                        off.Insert(L"on", JsonValue::CreateBooleanValue(false));
                        set(id, off);
                    });
                    picked.Children().Append(remove);
                }
            }
            shape.clear();
            for (auto const& option : arr(now, L"options")) shape += str(option, L"id") + str(option, L"count") + L"\n";
            if (shape == *offered) return;
            *offered = shape;
            ids->clear();
            auto items = single_threaded_observable_vector<IInspectable>();
            for (auto const& option : arr(now, L"options")) {
                Row row;
                row.set(str(option, L"title"), {}, str(option, L"count"), {});
                AutomationProperties::SetName(row.root, str(option, L"title"));
                items.Append(row.root);
                ids->push_back(str(option, L"id"));
            }
            box.ItemsSource(items);
            box.IsSuggestionListOpen(items.Size() > 0 && !box.Text().empty() && box.FocusState() != FocusState::Unfocused);
        });
        return panel;
    }

    /// Any of several, with All and None.
    UIElement checks(JsonObject const& item) {
        auto panel = labelled(item);
        auto id = str(item, L"id");
        StackPanel all, list;
        all.Orientation(Orientation::Horizontal);
        for (auto [title, on] : {std::pair{L"All", true}, std::pair{L"None", false}}) {
            HyperlinkButton button;
            button.Content(box_value(title));
            button.Click([this, id, on](auto&&, auto&&) { send(L"set", id, L"on", JsonValue::CreateBooleanValue(on)); });
            all.Children().Append(button);
        }
        panel.Children().Append(all);
        panel.Children().Append(list);
        struct Box {
            CheckBox box{nullptr};
            TextBlock count{nullptr};
        };
        item_updates.push_back([this, id, all, list, boxes = std::make_shared<std::vector<Box>>(), shown = std::make_shared<std::wstring>()](JsonObject const& now) {
            auto options = arr(now, L"options");
            std::wstring shape;
            for (auto const& option : options) shape += str(option, L"id") + L"\n";
            if (shape != *shown) {
                *shown = shape;
                boxes->clear();
                list.Children().Clear();
                for (auto const& option : options) {
                    Box one{CheckBox(), remark({})};
                    StackPanel content;
                    content.Orientation(Orientation::Horizontal);
                    content.Spacing(8);
                    if (auto color = str(option, L"color"); !color.empty()) {
                        Shapes::Ellipse dot;
                        dot.Width(10);
                        dot.Height(10);
                        dot.Fill(colour(color));
                        content.Children().Append(dot);
                    }
                    TextBlock title;
                    title.Text(str(option, L"title"));
                    content.Children().Append(title);
                    one.count.VerticalAlignment(VerticalAlignment::Center);
                    content.Children().Append(one.count);
                    one.box.Content(content);
                    AutomationProperties::SetName(one.box, str(option, L"title"));
                    one.box.Click([this, id, value = str(option, L"id")](IInspectable const& sender, auto&&) {
                        JsonObject picked;
                        picked.Insert(L"value", JsonValue::CreateStringValue(value));
                        picked.Insert(L"on", JsonValue::CreateBooleanValue(unbox_value_or<bool>(sender.as<CheckBox>().IsChecked(), false)));
                        set(id, picked);
                    });
                    list.Children().Append(one.box);
                    boxes->push_back(one);
                }
            }
            auto enabled = flag(now, L"enabled");
            for (auto const& button : all.Children()) button.as<Control>().IsEnabled(enabled);
            for (size_t i = 0; i < boxes->size(); ++i) {
                (*boxes)[i].box.IsChecked(flag(options[i], L"on"));
                (*boxes)[i].box.IsEnabled(enabled);
                put((*boxes)[i].count, str(options[i], L"count"));
            }
        });
        return panel;
    }

    /// A lowest and a highest value.
    UIElement range(JsonObject const& item) {
        auto panel = labelled(item);
        Slider low, high;
        for (auto const& [bar, title] : {std::pair{low, L"Lowest"}, std::pair{high, L"Highest"}}) {
            bar.Minimum(num(item, L"min"));
            bar.Maximum(num(item, L"max"));
            bar.StepFrequency(num(item, L"step"));
            bar.Header(box_value(title));
            AutomationProperties::SetName(bar, str(item, L"title") + L", " + title);
            bar.ValueChanged([this, low, high, id = str(item, L"id")](auto&&, auto&&) {
                if (busy) return;
                JsonObject both;
                both.Insert(L"low", JsonValue::CreateNumberValue(low.Value()));
                both.Insert(L"high", JsonValue::CreateNumberValue(high.Value()));
                set(id, both);
            });
            panel.Children().Append(bar);
        }
        auto reading = panel.Children().GetAt(1).as<TextBlock>();  // the hint, which says the range
        item_updates.push_back([low, high, reading](JsonObject const& now) {
            put(reading, str(now, L"hint"));
            if (low.Value() != num(now, L"low")) low.Value(num(now, L"low"));
            if (high.Value() != num(now, L"high")) high.Value(num(now, L"high"));
        });
        return panel;
    }

    static StackPanel labelled(JsonObject const& item) {
        StackPanel panel;
        TextBlock title;
        title.Text(str(item, L"title"));
        title.TextWrapping(TextWrapping::Wrap);
        panel.Children().Append(title);
        if (auto hint = str(item, L"hint"); !hint.empty()) panel.Children().Append(remark(hint));
        return panel;
    }

    UIElement toggle(JsonObject const& item, hstring const& command, hstring const& key) {
        Grid grid;
        auto label = labelled(item);
        label.Margin({0, 0, 60, 0});
        label.VerticalAlignment(VerticalAlignment::Center);
        ToggleSwitch box;
        box.OnContent(nullptr);
        box.OffContent(nullptr);
        box.MinWidth(0);
        box.HorizontalAlignment(HorizontalAlignment::Right);
        AutomationProperties::SetName(box, str(item, L"title"));
        box.Toggled([this, command, id = str(item, L"id")](IInspectable const& sender, auto&&) {
            if (!busy) send(command, id, L"on", JsonValue::CreateBooleanValue(sender.as<ToggleSwitch>().IsOn()));
        });
        grid.Children().Append(label);
        grid.Children().Append(box);
        item_updates.push_back([box, key](JsonObject const& now) {
            if (box.IsOn() != flag(now, key)) box.IsOn(flag(now, key));
        });
        return grid;
    }

    UIElement choice(JsonObject const& item) {
        auto panel = labelled(item);
        ComboBox box;
        box.HorizontalAlignment(HorizontalAlignment::Stretch);
        auto shape = std::make_shared<std::wstring>();
        auto ids = std::make_shared<std::vector<hstring>>();
        box.SelectionChanged([this, ids, id = str(item, L"id")](IInspectable const& sender, auto&&) {
            auto at = sender.as<ComboBox>().SelectedIndex();
            if (!busy && at >= 0 && at < static_cast<int>(ids->size())) send(L"set", id, L"value", JsonValue::CreateStringValue((*ids)[at]));
        });
        panel.Children().Append(box);
        item_updates.push_back([box, shape, ids](JsonObject const& now) { fill(box, now, *shape, *ids); });
        return panel;
    }

    UIElement slider(JsonObject const& item) {
        auto panel = labelled(item);
        Slider bar;
        bar.Minimum(num(item, L"min"));
        bar.Maximum(num(item, L"max"));
        AutomationProperties::SetName(bar, str(item, L"title"));
        bar.ValueChanged([this, id = str(item, L"id")](auto&&, Primitives::RangeBaseValueChangedEventArgs const& args) {
            if (!busy) send(L"set", id, L"value", JsonValue::CreateNumberValue(args.NewValue()));
        });
        panel.Children().Append(bar);
        item_updates.push_back([bar](JsonObject const& now) {
            if (bar.Value() != num(now, L"number")) bar.Value(num(now, L"number"));
        });
        return panel;
    }

    #ifdef DEBUG
    /// Opens what RUSTRADAR_SHOW names, for the pictures CI takes (as platform/apple/Model.swift).
    bool rehearsed = false, picked = false, posing = false;
    void rehearse(JsonObject const& doc) {
        wchar_t text[64]{};
        if (rehearsed || !GetEnvironmentVariableW(L"RUSTRADAR_SHOW", text, 64)) return;
        std::wstring show{text};
        auto dash = show.find(L'-');
        auto mode = show.substr(0, dash), then = dash == std::wstring::npos ? L"" : show.substr(dash + 1);
        if (str(doc, L"mode") != mode) return send(L"mode", hstring(mode));
        if (then == L"settings" || then.empty()) {
            rehearsed = true;
            if (!then.empty()) show_options(true);
        } else if (then == L"filters" || then == L"keys" || then == L"help") {
            rehearsed = true;
            send(then);
        } else if (then == L"over") {
            rehearsed = posing = true;
            for (int i = 0; i < 7; ++i) send(L"zoom", {}, L"value", JsonValue::CreateNumberValue(1));
            send(L"set", L"railMap", L"on", JsonValue::CreateBooleanValue(true));
            show_hover(JsonObject::Parse(LR"({"x":620,"y":300,"title":"SAS1423","progress":0.4,"lines":[{"text":"A20N · SE-ROH","tone":""},{"text":"ARN → CPH","tone":""},{"text":"Signal at danger","tone":"warn"}]})"));
        } else if (!picked) {
            auto listed = arr(obj(doc, L"list"), L"rows");
            if (listed.empty()) return;
            picked = true;
            send(L"pick", str(listed[listed.size() > 1 ? 1 : 0], L"id"));
        } else if (obj(doc, L"detail")) {
            rehearsed = true;
            if (then != L"detail") send(L"tab", hstring(then));
        }
    }
    #endif
};

Host* g_host = nullptr;  // for the life of the process, as XAML's own thread state is

template <class F>
bool guarded(F&& run) {
    try {
        run();
        return true;
    } catch (hresult_error const& e) {
        log((to_string(e.message()) + " " + std::to_string(static_cast<int32_t>(e.code()))).c_str());
    } catch (std::exception const& e) {
        log(e.what());
    } catch (...) {
        log("failed");
    }
    return false;
}

}  // namespace

extern "C" __declspec(dllexport) bool rustradar_native_attach(void* window, Send send) {
    return guarded([&] {
        wchar_t path[MAX_PATH]{};
        HMODULE self{};
        check_bool(GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, reinterpret_cast<LPCWSTR>(&rustradar_native_attach), &self));
        check_bool(GetModuleFileNameW(self, path, MAX_PATH));
        g_folder = std::wstring(path).substr(0, std::wstring(path).find_last_of(L'\\'));
        // WinUI loads its parts by name
        SetDllDirectoryW(g_folder.c_str());
        Context context;
        auto host = new Host;
        host->window = static_cast<HWND>(window);
        host->to_rust = send;
        host->start();
        g_host = host;
    });
}

extern "C" __declspec(dllexport) void rustradar_native_update(const char* json) {
    if (!g_host) return;
    guarded([&] {
        Context context;
        auto message = JsonObject::Parse(to_hstring(json));
        message.HasKey(L"hover") ? g_host->show_hover(obj(message, L"hover")) : g_host->show(message);
    });
    g_host->busy = false;
}

/// A message before the window gets it: Tab, the arrows and shortcuts inside the islands.
extern "C" __declspec(dllexport) bool rustradar_native_message(const MSG* message) {
    return g_host && ContentPreTranslateMessage(message);
}
