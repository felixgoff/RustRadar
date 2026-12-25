// The Windows interface: WinUI 3 in XAML islands over the map's window, one for each panel of the
// theme (crates/core/src/theme.rs, docs/THEMES.md), and for the settings, the card beside the pointer
// and the speed limits' key. Made from the document crates/app/src/native.rs hands over
// (`Model::document`), whose `Model::action` takes the commands sent back. Built by build.ps1 into
// winui\rustradar_native.dll, which native.rs loads; if anything here fails, the interface Rust
// draws stays.

#include <windows.h>
#undef GetCurrentTime
#include <commctrl.h>
#include <unknwn.h>

#include <algorithm>
#include <cmath>
#include <functional>
#include <limits>
#include <memory>
#include <optional>
#include <string>
#include <vector>

#include <Microsoft.UI.Dispatching.Interop.h>
#include <winrt/Microsoft.UI.Composition.h>
#include <winrt/Microsoft.UI.Content.h>
#include <winrt/Microsoft.UI.Dispatching.h>
#include <winrt/Microsoft.UI.Input.h>
#include <winrt/Microsoft.UI.Interop.h>
#include <winrt/Microsoft.UI.Windowing.h>
#include <winrt/Microsoft.UI.Xaml.Automation.Peers.h>
#include <winrt/Microsoft.UI.Xaml.Automation.h>
#include <winrt/Microsoft.UI.Xaml.Controls.Primitives.h>
#include <winrt/Microsoft.UI.Xaml.Controls.h>
#include <winrt/Microsoft.UI.Xaml.Documents.h>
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
#include <winrt/Windows.UI.Composition.h>
#include <winrt/Windows.UI.Text.h>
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

// (DispatcherQueue.h has a second IInspectable)
struct QueueOptions { DWORD size, thread, apartment; };
extern "C" HRESULT __stdcall CreateDispatcherQueueController(QueueOptions, void**);

/// Nothing behind an island but the map: without a backdrop of its own WinUI paints one, all white.
struct Clear : Media::SystemBackdropT<Clear> {
    using Target = winrt::Microsoft::UI::Composition::ICompositionSupportsSystemBackdrop;
    void OnTargetConnected(Target const& target, XamlRoot const& root) {
        Media::SystemBackdropT<Clear>::OnTargetConnected(target, root);
        // (the system's own compositor, which wants the system's own queue on this thread)
        static winrt::Windows::System::DispatcherQueueController queue = [] {
            winrt::Windows::System::DispatcherQueueController made{nullptr};
            if (!winrt::Windows::System::DispatcherQueue::GetForCurrentThread())
                check_hresult(CreateDispatcherQueueController({sizeof(QueueOptions), 2, 0}, put_abi(made)));  // on this thread, COM as it is
            return made;
        }();
        static winrt::Windows::UI::Composition::Compositor compositor;
        target.SystemBackdrop(compositor.CreateColorBrush({}));
    }
    void OnTargetDisconnected(Target const& target) {
        target.SystemBackdrop(nullptr);
        Media::SystemBackdropT<Clear>::OnTargetDisconnected(target);
    }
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

// ---- the theme ----------------------------------------------------------------------------------

using winrt::Windows::UI::Color;

/// `#rrggbb` or `#rrggbbaa`.
Color hue(hstring const& hex) {
    auto n = hex.size() >= 7 ? static_cast<uint32_t>(wcstoul(hex.c_str() + 1, nullptr, 16)) : 0x808080u;
    if (hex.size() < 9) n = n << 8 | 255;
    return {static_cast<uint8_t>(n), static_cast<uint8_t>(n >> 24), static_cast<uint8_t>(n >> 16), static_cast<uint8_t>(n >> 8)};
}
Color white(double alpha) { return {static_cast<uint8_t>(alpha * 255 + 0.5), 255, 255, 255}; }
Color faded(Color c, double by) { return {static_cast<uint8_t>(c.A * by), c.R, c.G, c.B}; }
Media::SolidColorBrush brush(Color c) { return Media::SolidColorBrush(c); }

/// The theme's colours and sizes (crates/core/src/theme.rs, `Look`).
struct Look {
    std::wstring raw;
    Color accent, on_accent, panel, border, fill, text, muted, good, warn, bad, page, chip;
    double radius = 8, control = 4, tile = 4, size = 14, small_ = 12, button = 32, field = 32;
    bool filled = false;

    void read(JsonObject const& now) {
        raw = now.Stringify();
        for (auto [key, into] : {std::pair{L"accent", &accent}, std::pair{L"onAccent", &on_accent}, std::pair{L"panel", &panel}, std::pair{L"border", &border}, std::pair{L"fill", &fill}, std::pair{L"text", &text}, std::pair{L"muted", &muted}, std::pair{L"good", &good}, std::pair{L"warn", &warn}, std::pair{L"bad", &bad}, std::pair{L"page", &page}, std::pair{L"chip", &chip}})
            *into = hue(str(now, key));
        for (auto [key, into] : {std::pair{L"radius", &radius}, std::pair{L"control", &control}, std::pair{L"tile", &tile}, std::pair{L"textSize", &size}, std::pair{L"small", &small_}, std::pair{L"button", &button}, std::pair{L"field", &field}})
            *into = num(now, key);
        filled = flag(now, L"filled");
    }
    Color tone(hstring const& name) const { return name == L"good" ? good : name == L"warn" ? warn : name == L"bad" ? bad : muted; }
    double corner(double height) const { return (std::min)(control, height / 2); }
} look;

CornerRadius rounded(double r) { return {r, r, r, r}; }

/// Text of the theme's, each line as high as the themes were drawn with.
TextBlock words(hstring const& text, double size, uint16_t weight, Color c, double line = 1.35) {
    TextBlock block;
    block.Text(text);
    block.FontSize(size);
    block.FontWeight({weight});
    block.Foreground(brush(c));
    block.LineHeight(size * line);
    block.LineStackingStrategy(LineStackingStrategy::BlockLineHeight);
    block.TextTrimming(TextTrimming::CharacterEllipsis);
    block.TextWrapping(TextWrapping::NoWrap);
    return block;
}
TextBlock words(hstring const& text) { return words(text, look.size, 400, look.text); }
TextBlock small_words(hstring const& text, uint16_t weight = 400) { return words(text, look.small_, weight, look.muted); }

std::wstring hex(Color c) {
    wchar_t out[10];
    swprintf(out, 10, L"#%02x%02x%02x%02x", c.A, c.R, c.G, c.B);
    return out;
}

// The themes' icons, in lines on 24 by 24.
constexpr wchar_t SEARCH[] = L"M4.5 11a6.5 6.5 0 1 0 13 0a6.5 6.5 0 1 0 -13 0M16 16l4.5 4.5";
constexpr wchar_t FILTER[] = L"M4 7h16M7 12h10M10 17h4";
constexpr wchar_t MAP[] = L"M3 6.5l6-2.5 6 2.5 6-2.5v13.5L15 20l-6-2.5L3 20zM9 4v13.5M15 6.5V20";
constexpr wchar_t COMPASS[] = L"M3 12a9 9 0 1 0 18 0a9 9 0 1 0 -18 0M15.5 8.5l-2 5-5 2 2-5z";
constexpr wchar_t CROSS[] = L"M6 6l12 12M18 6L6 18";
constexpr wchar_t SIDE[] = L"M6 4.5h12a3 3 0 0 1 3 3v9a3 3 0 0 1 -3 3h-12a3 3 0 0 1 -3 -3v-9a3 3 0 0 1 3 -3zM9 4.5v15";
constexpr wchar_t PLUS[] = L"M12 5v14M5 12h14";
constexpr wchar_t MINUS[] = L"M5 12h14";
constexpr wchar_t MORE[] = L"M5 12h.01M12 12h.01M19 12h.01";
constexpr wchar_t EYE[] = L"M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12zM9.2 12a2.8 2.8 0 1 0 5.6 0a2.8 2.8 0 1 0 -5.6 0";
constexpr wchar_t GEAR[] = L"M8.8 12a3.2 3.2 0 1 0 6.4 0a3.2 3.2 0 1 0 -6.4 0M12 3v3M12 18v3M3 12h3M18 12h3M5.6 5.6l2.1 2.1M16.3 16.3l2.1 2.1M18.4 5.6l-2.1 2.1M7.7 16.3l-2.1 2.1";
constexpr wchar_t BACK[] = L"M14.5 5.5L8 12l6.5 6.5";
constexpr wchar_t NEXT[] = L"M9 6l6 6-6 6";
constexpr wchar_t SORT[] = L"M8 5v14M5 16l3 3 3-3M16 19V5M13 8l3-3 3 3";
constexpr wchar_t FOLLOW[] = L"M20.5 3.5L3.5 11l7 2.5 2.5 7z";
constexpr wchar_t TRAIN[] = L"M9 3.5h6a3 3 0 0 1 3 3v7a3 3 0 0 1 -3 3h-6a3 3 0 0 1 -3 -3v-7a3 3 0 0 1 3 -3zM6 11h12M9 20l1.5-3M15 20l-1.5-3";
constexpr wchar_t SHIP[] = L"M4 14h16l-2.5 5h-11zM7 14V9h10v5M12 9V5";
constexpr wchar_t INFO[] = L"M3 12a9 9 0 1 0 18 0a9 9 0 1 0 -18 0M12 11v5M12 8h.01";
constexpr wchar_t PLACE[] = L"M12 21s-6.5-6-6.5-11a6.5 6.5 0 0 1 13 0c0 5-6.5 11-6.5 11zM9.8 10a2.2 2.2 0 1 0 4.4 0a2.2 2.2 0 1 0 -4.4 0";
constexpr wchar_t PLANE[] = L"M12 2.2c.9 0 1.4 1 1.4 2.3v4.7l7.4 4.6v2l-7.4-2.3v4.4l2.1 1.6v1.5L12 20l-3.5 1v-1.5l2.1-1.6v-4.4l-7.4 2.3v-2l7.4-4.6V4.5c0-1.3.5-2.3 1.4-2.3z";

#define XAML_NS L" xmlns=\"http://schemas.microsoft.com/winfx/2006/xaml/presentation\" xmlns:x=\"http://schemas.microsoft.com/winfx/2006/xaml\""

/// What `inside`, on `side` by `side`, is at `size`.
FrameworkElement drawing(std::wstring const& inside, double side, double size) {
    auto edge = std::to_wstring(side);
    auto element = Markup::XamlReader::Load(L"<Viewbox" XAML_NS L" Stretch=\"Uniform\"><Canvas Width=\"" + edge + L"\" Height=\"" + edge + L"\">" + inside + L"</Canvas></Viewbox>").as<FrameworkElement>();
    element.Width(size);
    element.Height(size);
    element.HorizontalAlignment(HorizontalAlignment::Center);
    element.VerticalAlignment(VerticalAlignment::Center);
    element.IsHitTestVisible(false);
    AutomationProperties::SetAccessibilityView(element, Automation::Peers::AccessibilityView::Raw);
    return element;
}

FrameworkElement icon(std::wstring const& data, double size, Color c) {
    auto paint = data == PLANE ? L"Fill=\"" + hex(c) + L"\"" : L"StrokeThickness=\"" + std::wstring(data == MORE ? L"3" : L"1.8") + L"\" StrokeStartLineCap=\"Round\" StrokeEndLineCap=\"Round\" StrokeLineJoin=\"Round\" Stroke=\"" + hex(c) + L"\"";
    return drawing(L"<Path Data=\"" + data + L"\" " + paint + L"/>", 24, size);
}
FrameworkElement icon(std::wstring const& data, double size = 18) { return icon(data, size, look.text); }

/// The icon of a mode, or of what a search found.
std::wstring sign(hstring const& kind) { return kind == L"trains" || kind == L"train" ? TRAIN : kind == L"ships" || kind == L"ship" ? SHIP : kind == L"aircraft" || kind == L"flight" ? PLANE : PLACE; }

enum class Kind { go, plain, bare };

/// Gives a button the theme's colours, also under the pointer.
void dress(Control const& button, Color back, Color over, Color text) {
    auto own = button.Resources();
    for (auto [state, c] : {std::pair{L"", back}, std::pair{L"PointerOver", over}, std::pair{L"Pressed", faded(over, 0.8)}, std::pair{L"Disabled", faded(back, 0.5)}}) {
        own.Insert(box_value(hstring(L"ButtonBackground") + state), brush(c));
        own.Insert(box_value(hstring(L"ButtonForeground") + state), brush(std::wstring_view(state) == L"Disabled" ? faded(text, 0.45) : text));
        own.Insert(box_value(hstring(L"ButtonBorderBrush") + state), brush({}));
    }
    button.Background(brush(back));
    button.Foreground(brush(text));
    button.BorderThickness({});
}

Button knob(IInspectable const& content, Kind kind, std::function<void()> then, hstring const& name = {}) {
    Button button;
    button.Content(content);
    if (kind == Kind::go) dress(button, look.accent, faded(look.accent, 0.88), look.on_accent);
    else dress(button, kind == Kind::plain ? look.fill : Color{}, kind == Kind::plain ? white(0.16) : look.fill, look.text);
    button.FontSize(look.size);
    button.FontWeight({static_cast<uint16_t>(kind == Kind::go ? 600 : 400)});
    button.Height(look.button);
    button.MinWidth(look.button);
    button.Padding({14, 0, 14, 0});
    button.CornerRadius(rounded(look.corner(look.button)));
    button.Click([then](auto&&, auto&&) { then(); });
    if (!name.empty()) {
        AutomationProperties::SetName(button, name);
        ToolTipService::SetToolTip(button, box_value(name));
    }
    return button;
}

/// A button of an icon alone, or of a word as short.
Button tool(IInspectable const& content, hstring const& name, std::function<void()> then, Kind kind = Kind::bare) {
    auto button = knob(content, kind, then, name);
    button.Padding({});
    button.Width(look.button);
    return button;
}

/// A button that looks like what is in it.
Button plain(IInspectable const& content, std::function<void()> then, hstring const& name = {}) {
    auto button = knob(content, Kind::bare, then);
    dress(button, {}, {}, look.text);
    button.Height(std::numeric_limits<double>::quiet_NaN());
    button.MinWidth(0);
    button.MinHeight(0);
    button.Padding({});
    button.HorizontalContentAlignment(HorizontalAlignment::Stretch);
    if (!name.empty()) AutomationProperties::SetName(button, name);
    return button;
}

StackPanel row_of(double gap, std::initializer_list<UIElement> parts) {
    StackPanel row;
    row.Orientation(Orientation::Horizontal);
    row.Spacing(gap);
    for (auto const& part : parts) {
        if (auto element = part.try_as<FrameworkElement>()) element.VerticalAlignment(VerticalAlignment::Center);
        row.Children().Append(part);
    }
    return row;
}
StackPanel column_of(double gap, std::initializer_list<UIElement> parts) {
    StackPanel column;
    column.Spacing(gap);
    for (auto const& part : parts) column.Children().Append(part);
    return column;
}

/// Parts side by side, the ones whose width is -1 sharing what the others leave.
Grid across(double gap, std::vector<std::pair<UIElement, double>> const& parts) {
    Grid grid;
    grid.ColumnSpacing(gap);
    int at = 0;
    for (auto const& [part, width] : parts) {
        ColumnDefinition column;
        column.Width(width < 0 ? GridLength{-width, GridUnitType::Star} : width == 0 ? GridLength{1, GridUnitType::Auto} : GridLength{width, GridUnitType::Pixel});
        grid.ColumnDefinitions().Append(column);
        Grid::SetColumn(part.as<FrameworkElement>(), at++);
        grid.Children().Append(part);
    }
    return grid;
}

Border hairline(double alpha) {
    Border line;
    line.Height(1);
    line.Background(brush(white(alpha)));
    return line;
}

/// An airline's letters, or what the row is of.
Border mark(hstring const& letters, hstring const& kind, double size) {
    Border border;
    border.Width(size);
    border.Height(size);
    border.CornerRadius(rounded(look.filled ? (std::max)(4.0, std::floor(size / 4)) : 4));
    border.Background(brush(letters.empty() ? look.fill : Color{255, 0xea, 0xf3, 0xfb}));
    if (letters.empty()) {
        border.Child(icon(sign(kind), size * 0.55));
    } else {
        auto text = words(letters, (std::max)(12.0, std::round(size * 0.4)), 700, {255, 0x0b, 0x4a, 0x78}, 1.2);
        text.HorizontalAlignment(HorizontalAlignment::Center);
        text.VerticalAlignment(VerticalAlignment::Center);
        border.Child(text);
    }
    AutomationProperties::SetAccessibilityView(border, Automation::Peers::AccessibilityView::Raw);
    return border;
}

// ---- pieces -------------------------------------------------------------------------------------

/// The settings, and the pages, which are made of the same controls.
constexpr wchar_t OPTIONS_XAML[] = LR"xaml(
<Grid xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml">
  <Grid.RowDefinitions><RowDefinition Height="Auto"/><RowDefinition Height="*"/></Grid.RowDefinitions>
  <Grid Margin="16,12,8,8">
    <TextBlock x:Name="OptionsTitle" Style="{StaticResource SubtitleTextBlockStyle}" VerticalAlignment="Center"/>
    <StackPanel Orientation="Horizontal" Spacing="8" HorizontalAlignment="Right">
      <Button x:Name="OptionsReset"/>
      <Button x:Name="OptionsClose" AutomationProperties.Name="Close"><SymbolIcon Symbol="Cancel"/></Button>
    </StackPanel>
  </Grid>
  <ScrollViewer Grid.Row="1"><StackPanel x:Name="Items" Margin="16,0,16,16" Spacing="8"/></ScrollViewer>
</Grid>)xaml";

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
Media::SolidColorBrush colour(hstring const& hex) { return brush(hue(hex)); }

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

/// A tone's colour, the theme's.
void paint(TextBlock const& block, hstring const& tone) { block.Foreground(brush(look.tone(tone))); }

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

constexpr double BAR = 44;  // the title bar; the theme's panels are placed under it

std::optional<double> opt(JsonObject const& o, std::wstring_view key) {
    auto v = o.TryLookup(key);
    return v && v.ValueType() == JsonValueType::Number ? std::optional{v.GetNumber()} : std::nullopt;
}
std::wstring raw(JsonObject const& o, std::wstring_view key) {
    auto v = o ? o.TryLookup(key) : nullptr;
    return v ? std::wstring(v.Stringify()) + L"\n" : L"\n";
}
JsonValue on_or_off(bool on) { return JsonValue::CreateBooleanValue(on); }

/// Whether `piece` has anything to show now (as platform/apple/Pieces.swift, `shows`).
bool shows(JsonObject const& piece, JsonObject const& doc) {
    auto detail = obj(doc, L"detail");
    auto kind = str(piece, L"piece");
    auto any = [&](std::wstring_view key) { return detail && !arr(detail, key).empty(); };
    if (kind == L"row" || kind == L"column") {
        for (auto const& item : arr(piece, L"items")) {
            auto inner = str(item, L"piece");
            if (inner != L"space" && inner != L"line" && shows(item, doc)) return true;
        }
        return false;
    }
    if (kind == L"title" || kind == L"hero" || kind == L"close" || kind == L"details" || kind == L"sections" || kind == L"back") return !!detail;
    if (kind == L"photo") return detail && !str(detail, L"photo").empty();
    if (kind == L"route") return detail && obj(detail, L"origin") && obj(detail, L"destination");
    if (kind == L"numbers" || kind == L"timeline" || kind == L"earlier") return any(kind);
    if (kind == L"chart") return detail && obj(detail, L"chart");
    if (kind == L"follow") return detail && detail.HasKey(L"following") && detail.Lookup(L"following").ValueType() == JsonValueType::Boolean;
    if (kind == L"actions") return detail && (shows(JsonObject::Parse(LR"({"piece":"follow"})"), doc) || flag(detail, L"canShow") || obj(detail, L"link"));
    return true;
}

bool trial(wchar_t way) {
    wchar_t text[16]{};
    GetEnvironmentVariableW(L"RUSTRADAR_TRIAL", text, 16);
    return wcschr(text, way);
}

struct Host {
    HWND window{};
    Send to_rust{};
    winrt::Microsoft::UI::Dispatching::DispatcherQueueController queue{nullptr};
    Application app{nullptr};
    Hosting::WindowsXamlManager xaml{nullptr};
    winrt::Microsoft::UI::Windowing::AppWindow frame_window{nullptr};

    /// Something over the map in a window of its own: the map gets the mouse everywhere else.
    struct Island {
        DesktopWindowXamlSource source{nullptr};
        winrt::Windows::Graphics::RectInt32 at{};
        bool shown = false;

        HWND window() const { return winrt::Microsoft::UI::GetWindowFromWindowId(source.SiteBridge().WindowId()); }
        /// Next to nothing all over, which lets the map through but keeps the mouse.
        void fill(int width, int height) const {
            BITMAPINFO info{{sizeof(BITMAPINFOHEADER), width, height, 1, 32}};
            void* bits{};
            auto dc = CreateCompatibleDC(nullptr);
            auto bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &bits, nullptr, 0);
            if (bitmap) {
                std::fill_n(static_cast<uint32_t*>(bits), static_cast<size_t>(width) * height, 0x01000000u);
                auto before = SelectObject(dc, bitmap);
                SIZE size{width, height};
                POINT from{};
                BLENDFUNCTION blend{AC_SRC_OVER, 0, 255, AC_SRC_ALPHA};
                if (!UpdateLayeredWindow(window(), nullptr, nullptr, &size, dc, &from, 0, &blend, ULW_ALPHA)) log(("fill: " + std::to_string(GetLastError())).c_str());
                SelectObject(dc, before);
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
        }
        void show(bool on) {
            if (on == shown) return;
            shown = on;
            on ? source.SiteBridge().Show() : source.SiteBridge().Hide();
        }
        void move(winrt::Windows::Graphics::RectInt32 to) {
            if (to.X == at.X && to.Y == at.Y && to.Width == at.Width && to.Height == at.Height) return;
            at = to;
            source.SiteBridge().MoveAndResize(to);
            if (trial(L'U')) fill(to.Width, to.Height);
        }
    };

    /// A piece on screen: made again when `key`, what it shows, changes.
    struct Slot {
        Border holder{nullptr};
        std::function<std::wstring(JsonObject const&)> key;
        std::function<UIElement(JsonObject const&)> make;
        std::function<void(JsonObject const&)> each;
        std::wstring now;
        bool made = false;
    };

    struct Panel {
        Island island;
        JsonObject spec{nullptr};
        std::wstring shape;
        std::vector<Slot> slots;
        bool wanted = false;
    };
    std::vector<std::pair<hstring, std::unique_ptr<Panel>>> panels;
    std::vector<Slot>* making = nullptr;  // where the pieces being made leave theirs
    Island bar, tail, options_island, notices_island, key_island, hover_island;
    FrameworkElement pane{nullptr}, key{nullptr}, hover{nullptr};
    Border options_frame{nullptr};
    StackPanel notices{nullptr};
    std::wstring bar_shape, order;
    std::optional<std::pair<double, double>> point;  // what is picked, on the map

    bool busy = false;  // controls are being set from the document: their events are not the user's
    bool options = false;
    std::wstring items_shape, notices_shape, key_shape, hover_shape;
    hstring hover_photo, hover_logo;
    double focus = 0;
    TextBox search{nullptr};
    std::vector<std::function<void(JsonObject const&)>> item_updates;
    JsonObject last{nullptr};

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
        // the system's controls in the themes' usual accent
        for (auto name : {L"SystemAccentColorLight2", L"SystemAccentColorLight3"}) app.Resources().Insert(box_value(name), box_value(Color{255, 0x60, 0xcd, 0xff}));
        app.Resources().MergedDictionaries().Append(XamlControlsResources());

        key = Markup::XamlReader::Load(KEY_XAML).as<FrameworkElement>();
        hover = Markup::XamlReader::Load(HOVER_XAML).as<FrameworkElement>();
        pane = Markup::XamlReader::Load(OPTIONS_XAML).as<FrameworkElement>();
        options_frame = Border();
        options_frame.Child(pane);
        notices = StackPanel();
        notices.Spacing(8);
        bar = island(Border());
        tail = island(Border());
        key_island = island(key);
        options_island = island(options_frame);
        notices_island = island(notices);
        hover_island = island(hover);
        // the mouse goes through these to the map, or to the title bar
        for (auto const* one : {&bar, &tail, &key_island, &hover_island}) one->source.SiteBridge().Disable();

        on_click(pane, L"OptionsReset", [this] { send(L"press", str(obj(obj(last, L"page"), L"secondary"), L"id")); });
        on_click(pane, L"OptionsClose", [this] { close_options(); });
        pane.KeyDown([this](auto&&, Input::KeyRoutedEventArgs const& args) {
            if (args.Key() == winrt::Windows::System::VirtualKey::Escape) close_options();
        });
        title_bar();
        check_bool(SetWindowSubclass(window, &Host::window_proc, 1, reinterpret_cast<DWORD_PTR>(this)));
    }

    Island island(UIElement const& content) {
        Island made;
        made.source = DesktopWindowXamlSource();
        made.source.Initialize(winrt::Microsoft::UI::GetWindowIdFromWindow(window));
        if (auto root = content.try_as<FrameworkElement>()) root.RequestedTheme(ElementTheme::Dark);
        made.source.Content(content);
        if (trial(L'C')) made.source.SystemBackdrop(make<Clear>());  // (WinUI crashes on one set before the content)
        // a layered window: the map shows through it, and it is its own to fill
        if (trial(L'U')) SetWindowLongPtrW(made.window(), GWL_EXSTYLE, GetWindowLongPtrW(made.window(), GWL_EXSTYLE) | WS_EX_LAYERED);
        if (trial(L'K')) {
            SetWindowLongPtrW(made.window(), GWL_EXSTYLE, GetWindowLongPtrW(made.window(), GWL_EXSTYLE) | WS_EX_LAYERED);
            SetLayeredWindowAttributes(made.window(), 0, 0, LWA_COLORKEY);
            SetWindowSubclass(made.window(), [](HWND window, UINT message, WPARAM w, LPARAM l, UINT_PTR, DWORD_PTR) -> LRESULT {
                if (message != WM_ERASEBKGND) return DefSubclassProc(window, message, w, l);
                RECT all{};
                GetClientRect(window, &all);
                FillRect(reinterpret_cast<HDC>(w), &all, static_cast<HBRUSH>(GetStockObject(BLACK_BRUSH)));
                return 1;
            }, 1, 0);
        }
        made.source.SiteBridge().Hide();
        return made;
    }

    /// The map runs up under the title bar, which the theme colours; the window keeps its size.
    void title_bar() {
        try {
            RECT before{}, after{}, whole{};
            GetClientRect(window, &before);
            frame_window = winrt::Microsoft::UI::Windowing::AppWindow::GetFromWindowId(winrt::Microsoft::UI::GetWindowIdFromWindow(window));
            auto title = frame_window.TitleBar();
            title.ExtendsContentIntoTitleBar(true);
            title.PreferredHeightOption(winrt::Microsoft::UI::Windowing::TitleBarHeightOption::Tall);
            title.ButtonForegroundColor(Color{255, 0xf3, 0xf5, 0xf9});
            title.ButtonHoverForegroundColor(Color{255, 255, 255, 255});
            title.ButtonInactiveForegroundColor(Color{255, 0x9a, 0xa3, 0xb0});
            title.ButtonBackgroundColor(Color{0, 0, 0, 0});
            title.ButtonInactiveBackgroundColor(Color{0, 0, 0, 0});
            GetClientRect(window, &after);
            GetWindowRect(window, &whole);
            if (!IsZoomed(window)) SetWindowPos(window, nullptr, 0, 0, whole.right - whole.left, whole.bottom - whole.top - (after.bottom - before.bottom), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        } catch (hresult_error const& e) {
            log(("title bar: " + to_string(e.message())).c_str());
        }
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

    void open_settings() {
        auto page = last ? obj(last, L"page") : nullptr;
        if (page) send(L"closePage", str(page, L"id"));
        show_options(page || !options);
    }

    static LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM w, LPARAM l, UINT_PTR, DWORD_PTR self) {
        auto result = DefSubclassProc(window, message, w, l);
        try {
            if (message == WM_SIZE || message == WM_DPICHANGED) {
                Context context;
                reinterpret_cast<Host*>(self)->layout();
            }
            // a click on the map takes the keyboard back from the islands
            if (message == WM_LBUTTONDOWN && GetFocus() != window) SetFocus(window);
        } catch (...) {
        }
        return result;
    }

    /// Ctrl K takes the keyboard to the search, wherever it is.
    bool shortcut(MSG const& message) {
        if (message.message == WM_LBUTTONDOWN || message.message == WM_POINTERDOWN || message.message == WM_KEYDOWN) {  // TRIAL
            wchar_t name[80]{};
            GetClassNameW(message.hwnd, name, 80);
            log(("got " + std::to_string(message.message) + " " + to_string(name)).c_str());
        }
        if (message.message != WM_KEYDOWN || message.wParam != 'K' || GetKeyState(VK_CONTROL) >= 0 || !search) return false;
        search.Focus(FocusState::Keyboard);
        return true;
    }

    // -- where things are

    double scale() const { return GetDpiForWindow(window) / 96.0; }

    /// Its window's size, in the themes' pixels.
    winrt::Windows::Foundation::Size room() const {
        RECT r{};
        GetClientRect(window, &r);
        return {static_cast<float>(r.right / scale()), static_cast<float>(r.bottom / scale())};
    }

    winrt::Windows::Graphics::RectInt32 pixels(double x, double y, double w, double h) const {
        auto px = [by = scale()](double v) { return static_cast<int32_t>(std::floor(v * by + 0.5)); };
        return {px(x), px(y), (std::max)(px(x + w) - px(x), 1), (std::max)(px(y + h) - px(y), 1)};
    }

    static winrt::Windows::Foundation::Size measure(UIElement const& content, double width = 100000, double height = 100000) {
        content.Measure({static_cast<float>(width), static_cast<float>(height)});
        auto size = content.DesiredSize();
        return {(std::max)(std::ceil(size.Width), 1.0f), (std::max)(std::ceil(size.Height), 1.0f)};
    }

    void layout() {
        if (!last) return;
        auto [w, h] = room();
        if (w <= 0 || h <= 0) return;
        auto layout = obj(last, L"layout");
        auto inset = frame_window ? frame_window.TitleBar().RightInset() / scale() : 0.0;
        bar.move(pixels(0, 0, (std::max)(w - inset, 1.0), BAR));
        for (auto& [id, panel] : panels)
            if (panel->wanted) place(id, *panel, w, h);

        auto wide = (std::min)(360.0, w - 28.0);
        auto high = (std::min)(560.0, h - BAR - 28.0);
        options_island.move(pixels(w - 14 - wide, BAR + 14, wide, high));
        auto said = (std::min)(420.0, w - 28.0);
        notices_island.move(pixels((w - said) / 2, BAR + 66, said, measure(notices, said).Height));
        auto free = obj(layout, L"map");
        auto size = measure(key);
        key_island.move(pixels((num(free, L"left") + w - num(free, L"right") - size.Width) / 2, h - num(free, L"bottom") - size.Height - 16, size.Width, size.Height));
    }

    /// One panel where the theme has it.
    void place(hstring const& id, Panel& panel, double w, double h) {
        auto at = obj(panel.spec, L"at");
        auto left = opt(at, L"left"), right = opt(at, L"right"), top = opt(at, L"top"), bottom = opt(at, L"bottom"), width = opt(at, L"width"), height = opt(at, L"height");
        auto content = panel.island.source.Content();
        if (id == L"bar") {
            auto size = measure(content, w - 320, BAR);
            auto rect = pixels((w - size.Width) / 2, (BAR - size.Height) / 2, size.Width, size.Height);
            panel.island.move(rect);
            // the title bar is for moving the window, except here
            auto id = winrt::Microsoft::UI::GetWindowIdFromWindow(window);
            winrt::Microsoft::UI::Input::InputNonClientPointerSource::GetForWindowId(id).SetRegionRects(winrt::Microsoft::UI::Input::NonClientRegionKind::Passthrough, {rect});
            return panel.island.show(true);
        }
        auto under = h - BAR;
        if (!str(at, L"beside").empty()) return hold(panel, w, h, width.value_or(316));
        if (!width && left && right) width = w - *left - *right;
        auto most = (std::max)(60.0, under - top.value_or(52) - bottom.value_or(14));
        if (!height && top && bottom) height = most;
        if (height) height = (std::min)(*height, most);
        if (!width || !height) {
            auto size = measure(content, width.value_or(100000), height.value_or(100000));
            if (!width) width = size.Width;
            if (!height) height = (std::min)(static_cast<double>(size.Height), most);
        }
        auto x = flag(at, L"centre") ? (w - *width) / 2 : left ? *left : w - right.value_or(0) - *width;
        auto y = BAR + (top ? *top : under - bottom.value_or(0) - *height);
        panel.island.move(pixels(x, y, *width, *height));
        panel.island.show(true);
    }

    /// The card beside what is picked on the map, with a tail to it; on its other side where it would leave the window.
    void hold(Panel& panel, double w, double h, double width) {
        panel.island.show(!!point);
        tail.show(!!point);
        if (!point) return;
        auto [x, y] = *point;
        auto height = static_cast<double>(measure(panel.island.source.Content(), width).Height);
        auto first = x + 44 + width <= w - 14;
        auto left = (std::min)((std::max)(first ? x + 44 : x - 44 - width, 14.0), w - 14 - width);
        auto top = (std::min)((std::max)({y - 150, y + 34 - height, BAR + 22}), h - height - 14);
        panel.island.move(pixels(left, top, width, height));
        auto middle = (std::min)((std::max)(y, top + 34), top + height - 34);
        tail.move(pixels(first ? left - 15 : left + width - 1, middle - 14, 16, 28));
        auto way = first ? L"right" : L"left";
        auto frame = tail.source.Content().as<Border>();
        if (unbox_value_or<hstring>(frame.Tag(), L"") == way) return;
        frame.Tag(box_value(way));
        frame.Child(drawing(std::wstring(L"<Path Fill=\"") + hex(look.panel) + L"\" Data=\"" + (first ? L"M22 0L7 14l15 14z" : L"M6 0l15 14L6 28z") + L"\"/>", 28, 28));
        frame.Child().as<FrameworkElement>().Margin({-6, 0, -6, 0});
    }

    /// Where on the map what is picked is now.
    void show_point(JsonObject const& message) {
        auto v = message.Lookup(L"at");
        point.reset();
        if (v.ValueType() == JsonValueType::Array && v.GetArray().Size() == 2) point = {v.GetArray().GetNumberAt(0), v.GetArray().GetNumberAt(1)};
        auto [w, h] = room();
        for (auto& [id, panel] : panels)
            if (panel->wanted && !str(obj(panel->spec, L"at"), L"beside").empty()) place(id, *panel, w, h);
    }

    // -- the document on screen

    void show(JsonObject const& doc) {
        last = doc;
        busy = true;
        auto style = obj(doc, L"look");
        if (look.raw != std::wstring(style.Stringify())) {
            look.read(style);
            tail.source.Content().as<Border>().Tag(nullptr);  // drawn again in the new colour
        }
        auto layout_ = obj(doc, L"layout");
        show_bar(obj(layout_, L"bar"));

        for (auto& [id, panel] : panels) panel->wanted = false;
        auto listed = arr(layout_, L"panels");
        if (auto top = obj(layout_, L"bar"); top && !arr(top, L"pieces").empty()) listed.push_back(top);
        std::wstring now_order;
        auto held = false;
        for (auto const& spec : listed) {
            auto id = str(spec, L"id");
            auto found = std::find_if(panels.begin(), panels.end(), [&](auto const& one) { return one.first == id; });
            if (found == panels.end()) {
                panels.emplace_back(id, std::make_unique<Panel>());
                found = panels.end() - 1;
                found->second->island = island(Border());
            }
            auto& panel = *found->second;
            panel.wanted = true;
            panel.spec = spec;
            held = held || !str(obj(spec, L"at"), L"beside").empty();
            now_order += id + L"\n";
            fill(id, panel, doc);
        }
        for (auto& [id, panel] : panels)
            if (!panel->wanted) panel->island.show(false);
        if (!held) tail.show(false);

        auto over = options || obj(doc, L"page");
        options_frame.Background(brush(look.panel));
        options_frame.BorderBrush(brush(look.border));
        options_frame.BorderThickness({1, 1, 1, 1});
        options_frame.CornerRadius(rounded((std::min)(look.radius, 20.0)));
        if (over) show_items(doc);
        show_notices(doc);
        show_key(obj(doc, L"speeds"));
        layout();
        options_island.show(over);
        notices_island.show(notices.Children().Size() > 0);
        if (now_order != order) {
            order = now_order;
            // from the back to the front
            auto raise = [](Island const& one) { SetWindowPos(one.window(), HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); };
            raise(bar);
            for (auto const& spec : listed)
                for (auto const& [id, panel] : panels)
                    if (id == str(spec, L"id")) raise(panel->island);
            for (auto const* one : {&tail, &key_island, &options_island, &notices_island, &hover_island}) raise(*one);
        }
        busy = false;
        #ifdef DEBUG
        rehearse(doc);
        #endif
    }

    void show_bar(JsonObject const& spec) {
        auto shape = spec ? std::wstring(spec.Stringify()) + look.raw : L"";
        if (shape == bar_shape) return;
        bar_shape = shape;
        bar.show(!!spec);
        if (!spec) return;
        auto frame = bar.source.Content().as<Border>();
        auto tint = str(spec, L"fill").empty() ? look.panel : hue(str(spec, L"fill"));
        frame.Background(brush(tint));
        auto name = row_of(10, {icon(PLANE, 16, look.accent), words(L"RustRadar", 12, 400, look.text)});
        name.Margin({16, 0, 0, 0});
        name.HorizontalAlignment(HorizontalAlignment::Left);
        frame.Child(name);
        // behind the window's own buttons, which the bar stops short of
        if (frame_window) {
            auto over = [&](uint8_t a, uint8_t b) { return static_cast<uint8_t>((a * tint.A + b * (255 - tint.A)) / 255); };
            Color solid{255, over(tint.R, look.page.R), over(tint.G, look.page.G), over(tint.B, look.page.B)};
            frame_window.TitleBar().ButtonBackgroundColor(solid);
            frame_window.TitleBar().ButtonInactiveBackgroundColor(solid);
        }
    }

    /// Brings a panel in line with the document: made again when its pieces change, else only those that do.
    void fill(hstring const& id, Panel& panel, JsonObject const& doc) {
        // not where it is: a panel that moves keeps what is typed in it
        std::wstring shape = look.raw + (fixed_height(panel.spec) ? L"1" : L"0");
        for (auto key : {L"pieces", L"padding", L"gap", L"fill", L"edge", L"radius", L"bare"}) shape += raw(panel.spec, key);
        std::function<void(std::vector<JsonObject> const&)> seen = [&](std::vector<JsonObject> const& pieces) {
            for (auto const& piece : pieces) {
                shape += shows(piece, doc) ? L"1" : L"0";
                seen(arr(piece, L"items"));
            }
        };
        seen(arr(panel.spec, L"pieces"));
        if (shape != panel.shape) {
            panel.shape = shape;
            panel.slots.clear();
            making = &panel.slots;
            frame(panel, doc, id == L"bar");
            making = nullptr;
        }
        for (auto& slot : panel.slots) {
            auto now = slot.key ? slot.key(doc) : std::wstring{};
            if (!slot.made || now != slot.now) {
                slot.made = true;
                slot.now = now;
                slot.holder.Child(slot.make(doc));
            }
            if (slot.each) slot.each(doc);
        }
    }

    static bool fixed_height(JsonObject const& spec) {
        auto at = obj(spec, L"at");
        return opt(at, L"height") || (opt(at, L"top") && opt(at, L"bottom"));
    }

    void frame(Panel& panel, JsonObject const& doc, bool in_bar) {
        auto const& spec = panel.spec;
        auto frame = panel.island.source.Content().as<Border>();
        auto bare = flag(spec, L"bare") || in_bar;
        auto edge = str(spec, L"edge");
        auto tint = str(spec, L"fill").empty() ? look.panel : hue(str(spec, L"fill"));
        frame.Background(bare ? nullptr : brush(tint));
        frame.BorderBrush(brush(look.border));
        frame.BorderThickness(bare ? Thickness{} : edge == L"left" ? Thickness{1, 0, 0, 0} : edge == L"right" ? Thickness{0, 0, 1, 0} : edge == L"top" ? Thickness{0, 1, 0, 0} : edge == L"bottom" ? Thickness{0, 0, 0, 1} : Thickness{1, 1, 1, 1});
        frame.CornerRadius(rounded(bare || !edge.empty() ? 0 : opt(spec, L"radius").value_or(look.radius)));
        auto room_ = spec.GetNamedArray(L"padding");
        auto up = in_bar ? 0.0 : room_.GetNumberAt(0), side = in_bar ? 0.0 : room_.GetNumberAt(1);
        auto pieces = arr(spec, L"pieces");
        auto inside = stack(pieces, false, num(spec, L"gap"), up, side, doc);
        inside.Margin({side, up, side, up});
        if (fixed_height(spec) && std::any_of(pieces.begin(), pieces.end(), [](auto const& p) { return str(p, L"piece") == L"sections"; })) {
            ScrollViewer scroll;
            scroll.HorizontalScrollMode(ScrollMode::Disabled);
            scroll.Content(inside);
            frame.Child(scroll);
        } else {
            frame.Child(inside);
        }
        if (str(spec, L"id") == L"credits") panel.island.source.SiteBridge().Disable();
    }

    /// Pieces under each other, or side by side.
    Grid stack(std::vector<JsonObject> const& pieces, bool side_by_side, double gap, double up, double side, JsonObject const& doc) {
        Grid grid;
        side_by_side ? grid.ColumnSpacing(gap) : grid.RowSpacing(gap);
        int at = 0;
        for (size_t n = 0; n < pieces.size(); ++n) {
            auto const& piece = pieces[n];
            // a line goes with what follows it
            if (!shows(piece, doc) || (str(piece, L"piece") == L"line" && n + 1 < pieces.size() && !shows(pieces[n + 1], doc))) continue;
            auto element = one(piece, side_by_side, up, side, doc);
            auto width = opt(piece, L"width");
            auto grows = flag(piece, L"grow") && !(side_by_side && width);
            GridLength length{1, grows ? GridUnitType::Star : GridUnitType::Auto};
            if (width) element.Width(*width);
            if (side_by_side) {
                ColumnDefinition column;
                column.Width(length);
                grid.ColumnDefinitions().Append(column);
                Grid::SetColumn(element, at);
                if (str(piece, L"piece") != L"line") element.VerticalAlignment(VerticalAlignment::Center);
            } else {
                RowDefinition row;
                row.Height(length);
                grid.RowDefinitions().Append(row);
                Grid::SetRow(element, at);
                if (width) element.HorizontalAlignment(HorizontalAlignment::Left);
                if (flag(piece, L"bleed")) element.Margin({-side, at == 0 ? -up : 0, -side, 0});
            }
            grid.Children().Append(element);
            ++at;
        }
        return grid;
    }

    /// One piece; what it shows is filled in from the document.
    FrameworkElement one(JsonObject const& piece, bool side_by_side, double up, double side, JsonObject const& doc) {
        auto kind = str(piece, L"piece");
        auto gap = opt(piece, L"gap").value_or(10);
        if (kind == L"row") return stack(arr(piece, L"items"), true, gap, up, side, doc);
        if (kind == L"column") return stack(arr(piece, L"items"), false, gap, up, side, doc);
        Slot slot;
        slot.holder = Border();
        auto style = str(piece, L"style");
        auto detail_of = [](std::initializer_list<std::wstring_view> keys) {
            return [keys = std::vector<std::wstring_view>(keys)](JsonObject const& doc) {
                std::wstring all;
                for (auto key : keys) all += raw(obj(doc, L"detail"), key);
                return all;
            };
        };
        auto top_of = [](std::initializer_list<std::wstring_view> keys) {
            return [keys = std::vector<std::wstring_view>(keys)](JsonObject const& doc) {
                std::wstring all;
                for (auto key : keys) all += raw(doc, key);
                return all;
            };
        };
        if (kind == L"space") {
            if (auto high = opt(piece, L"height")) slot.holder.Height(*high);
            return slot.holder;
        }
        if (kind == L"line") {
            slot.holder.Background(brush(white(0.12)));
            side_by_side ? slot.holder.Width(1) : slot.holder.Height(1);
            return slot.holder;
        }
        if (kind == L"search") search_piece(slot, piece);
        else if (kind == L"modes") slot.key = top_of({L"modes", L"mode"}), slot.make = [this, style](auto const& doc) { return modes(doc, style); };
        else if (kind == L"filters") slot.key = top_of({L"filters"}), slot.make = [this](auto const& doc) { return filters(doc); };
        else if (kind == L"quickFilters") quick_filters(slot);
        else if (kind == L"heading") {
            slot.key = [](JsonObject const& doc) {
                auto list = obj(doc, L"list");
                return raw(doc, L"modeTitle") + raw(list, L"title") + raw(list, L"total") + raw(list, L"phase") + raw(list, L"sort");
            };
            slot.make = [this, piece](auto const& doc) { return heading_piece(doc, piece); };
        }
        else if (kind == L"list") list_piece(slot, piece);
        else if (kind == L"settings") slot.make = [this](auto&&) { return link(icon(GEAR, 17), L"Settings", false, [this] { open_settings(); }); };
        else if (kind == L"fold") slot.key = top_of({L"folded"}), slot.make = [this](auto const& doc) {
            auto folded = flag(doc, L"folded");
            return tool(icon(SIDE), folded ? L"Show the panel" : L"Hide the panel", [this, folded] { send(L"fold", {}, L"on", on_or_off(!folded)); });
        };
        else if (kind == L"back") slot.make = [this](auto const& doc) {
            auto title = str(obj(doc, L"list"), L"title");
            auto button = knob(row_of(7, {icon(BACK, 16), words(title)}), Kind::bare, [this] { send(L"close"); }, L"Back to " + title);
            button.Padding({6, 0, 12, 0});
            return button;
        };
        else if (kind == L"photo") slot.key = detail_of({L"photo", L"photoAt", L"photos", L"photoCredit"}), slot.make = [this, piece](auto const& doc) { return photo(obj(doc, L"detail"), opt(piece, L"height").value_or(120), flag(piece, L"bleed") ? 0 : look.tile); };
        else if (kind == L"hero") slot.key = detail_of({L"photo", L"photoAt", L"photos", L"photoCredit", L"title", L"subtitle", L"registration", L"following"}), slot.make = [this, piece](auto const& doc) { return hero(obj(doc, L"detail"), piece); };
        else if (kind == L"title") slot.key = detail_of({L"title", L"subtitle", L"short", L"badges", L"logo", L"letters", L"kind"}), slot.make = [this, piece](auto const& doc) { return title(obj(doc, L"detail"), piece); };
        else if (kind == L"route") slot.key = detail_of({L"origin", L"destination", L"progress", L"left"}), slot.make = [this, piece](auto const& doc) { return route(obj(doc, L"detail"), opt(piece, L"size").value_or(28)); };
        else if (kind == L"numbers") slot.key = detail_of({L"numbers", L"facts"}), slot.make = [piece](auto const& doc) { return numbers(obj(doc, L"detail"), piece); };
        else if (kind == L"chart") slot.key = [](JsonObject const& doc) {
            auto chart = obj(obj(doc, L"detail"), L"chart");
            auto points = arr(chart, L"points");
            return raw(chart, L"empty") + raw(chart, L"zone") + raw(chart, L"xTicks") + std::to_wstring(points.size()) + (points.empty() ? L"" : std::wstring(points.back().Stringify()));
        }, slot.make = [piece](auto const& doc) { return chart(obj(obj(doc, L"detail"), L"chart"), opt(piece, L"height").value_or(74)); };
        else if (kind == L"timeline") slot.key = detail_of({L"timeline"}), slot.make = [](auto const& doc) { return timeline(arr(obj(doc, L"detail"), L"timeline")); };
        else if (kind == L"earlier") slot.key = detail_of({L"earlier"}), slot.make = [piece](auto const& doc) { return earlier(arr(obj(doc, L"detail"), L"earlier"), static_cast<size_t>(opt(piece, L"most").value_or(3))); };
        else if (kind == L"follow") slot.key = detail_of({L"following"}), slot.make = [this](auto const& doc) { return follow(obj(doc, L"detail")); };
        else if (kind == L"details") slot.make = [this](auto&&) { return knob(box_value(L"Details"), Kind::plain, [this] { send(L"details", {}, L"on", on_or_off(true)); }); };
        else if (kind == L"close") slot.key = detail_of({L"back"}), slot.make = [this](auto const& doc) {
            auto back = str(obj(doc, L"detail"), L"back");
            return tool(icon(CROSS), back.empty() ? hstring(L"Close") : back, [this] { send(L"close"); });
        };
        else if (kind == L"actions") slot.key = detail_of({L"following", L"canShow", L"canReload", L"reloading", L"link", L"kind"}), slot.make = [this, piece](auto const& doc) { return actions(obj(doc, L"detail"), opt(piece, L"most").value_or(9)); };
        else if (kind == L"sections") sections(slot);
        else if (kind == L"mapButtons") map_buttons(slot, piece);
        else if (kind == L"credits") slot.key = top_of({L"credits"}), slot.make = [](auto const& doc) {
            auto text = words(str(doc, L"credits"), 12, 400, {255, 0xd5, 0xdb, 0xe6});
            text.MaxWidth(300);
            text.TextWrapping(TextWrapping::Wrap);
            return row_of(6, {text, icon(INFO, 14, {255, 0xd5, 0xdb, 0xe6})});
        };
        else return slot.holder;
        auto holder = slot.holder;
        making->push_back(std::move(slot));
        return holder;
    }

    // -- finding things

    void search_piece(Slot& slot, JsonObject const& piece) {
        auto everything = str(piece, L"style") == L"everything";
        auto known = std::make_shared<hstring>(L"\n");
        auto text = std::make_shared<hstring>();
        TextBox box;
        TextBlock hint = words(L"Ctrl K", 12, 400, look.muted);
        auto clear = tool(icon(CROSS, 14, look.muted), L"Close search", [this] { leave_search(); });
        slot.make = [=, this](auto const& doc) {
            for (auto name : {L"TextControlBackground", L"TextControlBackgroundPointerOver", L"TextControlBackgroundFocused", L"TextControlBorderBrush", L"TextControlBorderBrushPointerOver", L"TextControlBorderBrushFocused"}) box.Resources().Insert(box_value(name), brush({}));
            for (auto name : {L"TextControlPlaceholderForeground", L"TextControlPlaceholderForegroundPointerOver", L"TextControlPlaceholderForegroundFocused"}) box.Resources().Insert(box_value(name), brush(look.muted));
            box.BorderThickness({});
            box.Padding({0, 5, 0, 5});
            box.MinHeight(0);
            box.FontSize(look.size);
            box.IsSpellCheckEnabled(false);
            box.VerticalAlignment(VerticalAlignment::Center);
            AutomationProperties::SetName(box, L"Search");
            box.TextChanged([this, text](IInspectable const& sender, auto&&) {
                auto now = sender.as<TextBox>().Text();
                // these events come late, after `busy`: the text tells the user's from the app's
                if (now == *text) return;
                *text = now;
                if (now.empty()) send(L"clearSearch");
                else send(L"search", {}, L"text", JsonValue::CreateStringValue(now));
            });
            box.GotFocus([this](auto&&, auto&&) { send(L"browse", {}, L"on", on_or_off(true)); });
            box.KeyDown([this](auto&&, Input::KeyRoutedEventArgs const& args) {
                if (args.Key() == winrt::Windows::System::VirtualKey::Escape) leave_search();
                if (args.Key() != winrt::Windows::System::VirtualKey::Enter) return;
                auto results = arr(obj(last, L"search"), L"results");
                if (!results.empty()) pick_result(str(results[0], L"id"));
            });
            auto inside = across(8, {{icon(SEARCH, 17, look.muted), 0}, {box, -1}, {hint, 0}, {clear, 0}});
            inside.Margin({12, 0, 6, 0});
            hint.VerticalAlignment(VerticalAlignment::Center);
            hint.Margin({0, 0, 8, 0});
            clear.Height(28);
            clear.Width(28);
            clear.MinWidth(28);
            Border field;
            field.Height(look.field);
            field.CornerRadius(rounded(look.corner(look.field)));
            if (!flag(piece, L"bare")) {
                field.Background(brush(look.fill));
                field.BorderBrush(brush({255, 0x9a, 0xa3, 0xb0}));
                field.BorderThickness({0, 0, 0, 1});
            }
            field.Child(inside);
            return field;
        };
        slot.each = [=, this](JsonObject const& doc) {
            search = box;
            auto now = obj(doc, L"search");
            auto placeholder = str(now, everything ? L"placeholderAll" : L"placeholder");
            if (box.PlaceholderText() != placeholder) box.PlaceholderText(placeholder);
            // its text changes only when the app's does: an answer to an earlier key never undoes a later one
            auto query = str(now, L"query") + L"\n" + str(doc, L"mode");
            if (query != *known) {
                *known = query;
                if (box.FocusState() == FocusState::Unfocused || str(now, L"query").empty()) {
                    *text = str(now, L"query");
                    box.Text(*text);
                }
            }
            auto open = !box.Text().empty() || flag(doc, L"browsing");
            clear.Visibility(visible(open));
            hint.Visibility(visible(everything && !open));
            if (num(now, L"focus") > focus) {
                focus = num(now, L"focus");
                box.Focus(FocusState::Keyboard);
            }
        };
    }

    void leave_search() {
        send(L"clearSearch");
        send(L"browse", {}, L"on", on_or_off(false));
        SetFocus(window);
    }

    void pick_result(hstring const& id) {
        send(L"result", id);
        send(L"browse", {}, L"on", on_or_off(false));
        SetFocus(window);
    }

    /// One of a few, side by side.
    UIElement segments(std::vector<JsonObject> const& items, hstring const& chosen, std::wstring const& command) {
        std::vector<std::pair<UIElement, double>> parts;
        for (auto const& item : items) {
            auto on = str(item, L"id") == chosen;
            auto text = words(str(item, L"title"), look.size, on ? 600 : 400, look.text);
            auto button = knob(text, Kind::bare, [this, command, id = str(item, L"id")] { send(command, id); });
            dress(button, on ? white(0.1) : Color{}, white(on ? 0.14 : 0.06), look.text);
            button.Height(look.button);
            button.Padding({12, 0, 12, 0});
            button.HorizontalAlignment(HorizontalAlignment::Stretch);
            AutomationProperties::SetName(button, str(item, L"title"));
            AutomationProperties::SetItemStatus(button, on ? L"Selected" : L"");
            Grid whole;
            whole.Children().Append(button);
            if (on) {
                Border under;
                under.Width(16);
                under.Height(3);
                under.CornerRadius(rounded(1.5));
                under.Background(brush(look.accent));
                under.VerticalAlignment(VerticalAlignment::Bottom);
                under.IsHitTestVisible(false);
                whole.Children().Append(under);
            }
            parts.push_back({whole, -1});
        }
        return across(0, parts);
    }

    /// A line of the panel at the side.
    UIElement link(UIElement const& sign, hstring const& name, bool on, std::function<void()> then) {
        auto button = plain(across(10, {{sign, 17}, {words(name), -1}}), then, name);
        if (on) dress(button, look.filled ? look.accent : white(0.09), look.filled ? look.accent : white(0.13), look.filled ? look.on_accent : look.text);
        else dress(button, {}, white(0.05), look.text);
        button.Height(34);
        button.Padding({10, 0, 10, 0});
        button.CornerRadius(rounded(4));
        button.HorizontalAlignment(HorizontalAlignment::Stretch);
        return marked(button, on);
    }

    /// `button`, with the accent down its side when it is the chosen one.
    static UIElement marked(Button const& button, bool on) {
        Grid whole;
        whole.CornerRadius(rounded(4));
        whole.Children().Append(button);
        if (on && !look.filled) {
            Border side;
            side.Width(3);
            side.HorizontalAlignment(HorizontalAlignment::Left);
            side.Background(brush(look.accent));
            side.IsHitTestVisible(false);
            whole.Children().Append(side);
        }
        return whole;
    }

    UIElement modes(JsonObject const& doc, hstring const& style) {
        auto all = arr(doc, L"modes");
        auto current = str(doc, L"mode");
        if (style != L"links") return segments(all, current, L"mode");
        StackPanel list;
        list.Spacing(2);
        for (auto const& mode : all) {
            auto id = str(mode, L"id");
            list.Children().Append(link(icon(sign(id), 17), str(mode, L"title"), id == current, [this, id] { send(L"mode", id); }));
        }
        return list;
    }

    UIElement filters(JsonObject const& doc) {
        auto count = static_cast<int>(num(doc, L"filters"));
        Grid whole;
        whole.HorizontalAlignment(HorizontalAlignment::Left);
        whole.Children().Append(tool(icon(FILTER), count > 0 ? L"Filters, " + to_hstring(count) + L" on" : hstring(L"Filters (F)"), [this] { send(L"filters"); }));
        if (count > 0) {
            Shapes::Ellipse dot;
            dot.Width(8);
            dot.Height(8);
            dot.Margin({0, 5, 5, 0});
            dot.Fill(brush(look.accent));
            dot.HorizontalAlignment(HorizontalAlignment::Right);
            dot.VerticalAlignment(VerticalAlignment::Top);
            dot.IsHitTestVisible(false);
            whole.Children().Append(dot);
        }
        return whole;
    }

    static hstring feet(double value) {
        auto text = std::to_wstring(static_cast<int>(value));
        if (text.size() > 3) text.insert(text.size() - 3, L",");
        return hstring(text) + L" ft";
    }

    /// A few filters in sight: checks, and the highest altitude.
    void quick_filters(Slot& slot) {
        struct Made {
            std::vector<std::pair<std::wstring, CheckBox>> boxes;
            Slider bar{nullptr};
            TextBlock low{nullptr}, high{nullptr};
            Button all{nullptr};
        };
        auto made = std::make_shared<Made>();
        slot.key = [](JsonObject const& doc) {
            std::wstring shape;
            for (auto const& item : arr(doc, L"quick")) {
                shape += str(item, L"id") + L"\n";
                for (auto const& option : arr(item, L"options")) shape += str(option, L"id") + L",";
            }
            return shape;
        };
        slot.make = [this, made](JsonObject const& doc) {
            *made = {};
            StackPanel into;
            into.Spacing(14);
            into.Margin({10, 0, 10, 0});
            made->all = plain(small_words(L"All filters"), [this] { send(L"filters"); }, L"All filters");
            auto first = true;
            for (auto const& item : arr(doc, L"quick")) {
                auto id = str(item, L"id");
                if (str(item, L"kind") == L"checks") {
                    StackPanel list;
                    list.Spacing(8);
                    list.Children().Append(first ? across(8, {{small_words(L"Show", 600), -1}, {made->all, 0}}).as<UIElement>() : small_words(str(item, L"title"), 600));
                    for (auto const& option : arr(item, L"options")) {
                        CheckBox box;
                        auto title = words(str(option, L"title"));
                        title.TextWrapping(TextWrapping::Wrap);
                        box.Content(title);
                        box.MinHeight(24);
                        box.MinWidth(0);
                        box.Padding({9, 0, 0, 0});
                        box.VerticalContentAlignment(VerticalAlignment::Center);
                        AutomationProperties::SetName(box, str(option, L"title"));
                        auto value = str(option, L"id");
                        box.Click([this, id, value](IInspectable const& sender, auto&&) {
                            JsonObject picked;
                            picked.Insert(L"value", JsonValue::CreateStringValue(value));
                            picked.Insert(L"on", on_or_off(unbox_value_or<bool>(sender.as<CheckBox>().IsChecked(), false)));
                            set(id, picked);
                        });
                        made->boxes.push_back({std::wstring(id + L"/" + value), box});
                        list.Children().Append(box);
                    }
                    into.Children().Append(list);
                } else {
                    Slider bar;
                    bar.Minimum(num(item, L"min"));
                    bar.Maximum(num(item, L"max"));
                    bar.StepFrequency((std::max)(num(item, L"step"), 1.0));
                    bar.Value(num(item, L"high"));
                    AutomationProperties::SetName(bar, L"Highest altitude");
                    made->bar = bar;
                    made->low = small_words({});
                    made->high = small_words({});
                    bar.ValueChanged([this, id, made](auto&&, Primitives::RangeBaseValueChangedEventArgs const& args) {
                        if (busy) return;
                        put(made->high, feet(args.NewValue()));
                        JsonObject both;
                        for (auto const& now : arr(last, L"quick"))
                            if (str(now, L"id") == id) both.Insert(L"low", JsonValue::CreateNumberValue(num(now, L"low")));
                        both.Insert(L"high", JsonValue::CreateNumberValue(args.NewValue()));
                        set(id, both);
                    });
                    into.Children().Append(column_of(0, {first ? across(8, {{small_words(str(item, L"title"), 600), -1}, {made->all, 0}}).as<UIElement>() : small_words(str(item, L"title"), 600), bar, across(8, {{made->low, -1}, {made->high, 0}})}));
                }
                first = false;
            }
            return into;
        };
        slot.each = [made](JsonObject const& doc) {
            auto on = static_cast<int>(num(doc, L"filters"));
            put(made->all.Content().as<TextBlock>(), on > 0 ? L"All filters (" + to_hstring(on) + L")" : hstring(L"All filters"));
            for (auto const& item : arr(doc, L"quick")) {
                for (auto const& option : arr(item, L"options"))
                    for (auto const& [id, box] : made->boxes)
                        if (id == std::wstring(str(item, L"id") + L"/" + str(option, L"id")) && unbox_value_or<bool>(box.IsChecked(), false) != flag(option, L"on")) box.IsChecked(flag(option, L"on"));
                if (str(item, L"kind") == L"checks" || !made->bar) continue;
                if (made->bar.Value() != num(item, L"high") && made->bar.FocusState() != FocusState::Pointer) made->bar.Value(num(item, L"high"));
                put(made->low, num(item, L"low") > 0 ? feet(num(item, L"low")) : hstring(L"Ground"));
                put(made->high, feet(made->bar.Value()));
            }
        };
    }

    UIElement heading_piece(JsonObject const& doc, JsonObject const& piece) {
        auto list = obj(doc, L"list");
        std::vector<std::pair<UIElement, double>> parts;
        auto text = str(piece, L"style") == L"text";
        auto title = text ? words(str(doc, L"modeTitle"), opt(piece, L"size").value_or(16), 700, look.text) : words(str(list, L"title"), look.size, 600, look.text);
        AutomationProperties::SetHeadingLevel(title, Automation::Peers::AutomationHeadingLevel::Level2);
        title.VerticalAlignment(VerticalAlignment::Center);
        parts.push_back({title, text ? 0 : -1});
        if (!text && flag(list, L"watched")) parts.push_back({row_of(6, {icon(EYE, 14, look.muted), small_words(L"watching")}), 0});
        else if (!text && str(list, L"phase") == L"rows") parts.push_back({small_words(to_hstring(static_cast<int>(num(list, L"total")))), 0});
        if (auto sort = obj(list, L"sort")) {
            auto button = tool(icon(SORT, 16), str(sort, L"title"), [] {});
            MenuFlyout menu;
            for (auto const& option : arr(sort, L"options")) {
                RadioMenuFlyoutItem item;
                item.Text(str(option, L"title"));
                item.IsChecked(str(option, L"id") == str(sort, L"value"));
                item.Click([this, id = str(option, L"id")](auto&&, auto&&) { send(L"sort", id); });
                menu.Items().Append(item);
            }
            button.Flyout(menu);
            button.Height(24);
            parts.push_back({button, 0});
        }
        auto row = across(8, parts);
        row.Margin(text ? Thickness{4, 0, 0, 0} : Thickness{10, 0, 10, 0});
        return row;
    }

    /// The list: rows, chips or a table; what a search found takes its place.
    void list_piece(Slot& slot, JsonObject const& piece) {
        struct Made {
            StackPanel into{nullptr};
            Border head{nullptr};
            std::vector<Border> rows;
            std::vector<std::wstring> keys;
            std::vector<hstring> ids;
            std::wstring shape;
        };
        auto made = std::make_shared<Made>();
        auto style = str(piece, L"style");
        slot.make = [=](auto&&) -> UIElement {
            *made = {};
            made->into = StackPanel();
            made->into.TabFocusNavigation(Input::KeyboardNavigationMode::Once);
            made->into.XYFocusKeyboardNavigation(Input::XYFocusKeyboardNavigationMode::Enabled);
            made->head = Border();
            ScrollViewer scroll;
            scroll.Content(made->into);
            if (style == L"chips") {
                made->into.Orientation(Orientation::Horizontal);
                made->into.Spacing(opt(piece, L"gap").value_or(8));
                scroll.HorizontalScrollMode(ScrollMode::Enabled);
                scroll.HorizontalScrollBarVisibility(ScrollBarVisibility::Hidden);
                scroll.VerticalScrollMode(ScrollMode::Disabled);
                scroll.VerticalScrollBarVisibility(ScrollBarVisibility::Hidden);
                return scroll;
            }
            if (style != L"table") made->into.Spacing(2);
            Grid whole;
            for (auto unit : {GridUnitType::Auto, GridUnitType::Star}) {
                RowDefinition row;
                row.Height({1, unit});
                whole.RowDefinitions().Append(row);
            }
            Grid::SetRow(scroll, 1);
            whole.Children().Append(made->head);
            whole.Children().Append(scroll);
            return whole;
        };
        slot.each = [=, this](JsonObject const& doc) {
            auto list = obj(doc, L"list"), found = obj(doc, L"search");
            auto results = arr(found, L"results");
            auto mode = str(doc, L"mode");
            auto searching = style != L"chips" && !str(found, L"query").empty() && !results.empty();
            auto listed = !searching && str(list, L"phase") == L"rows" && str(doc, L"error").empty();
            // everything but the rows: made again when it changes
            std::wstring shape = searching ? raw(found, L"results") : listed ? std::wstring(L"rows" + mode) + raw(list, L"columns") : raw(list, L"phase") + raw(list, L"message") + raw(list, L"showAll") + raw(doc, L"error");
            auto children = made->into.Children();
            if (shape != made->shape) {
                made->shape = shape;
                children.Clear();
                made->rows.clear();
                made->keys.clear();
                made->head.Child(nullptr);
                if (searching) return found_rows(made->into, results);
                if (!listed) return list_message(made->into, doc, list, style == L"chips");
                if (style == L"table") {
                    std::vector<UIElement> cells;
                    for (auto const& column : list.GetNamedArray(L"columns")) cells.push_back(words(column.GetString(), 13, 600, look.muted));
                    auto head = shares(cells);
                    head.Height(32);
                    made->head.Child(head);
                    made->head.BorderBrush(brush(white(0.12)));
                    made->head.BorderThickness({0, 0, 0, 1});
                }
            }
            if (!listed) return;
            auto rows = arr(list, L"rows");
            if (style == L"chips" && rows.size() > opt(piece, L"most").value_or(12)) rows.resize(static_cast<size_t>(opt(piece, L"most").value_or(12)));
            while (made->rows.size() > rows.size()) {
                children.RemoveAtEnd();
                made->rows.pop_back();
                made->keys.pop_back();
            }
            made->ids.clear();
            for (size_t i = 0; i < rows.size(); ++i) {
                made->ids.push_back(str(rows[i], L"id"));
                if (i == made->rows.size()) {
                    Border row;
                    if (style != L"chips") {
                        // highlighted on the map
                        row.PointerEntered([this, made, i](auto&&, auto&&) {
                            if (i < made->ids.size()) send(L"hover", made->ids[i]);
                        });
                        row.PointerExited([this](auto&&, auto&&) { send(L"hover"); });
                    }
                    made->rows.push_back(row);
                    made->keys.push_back({});
                    children.Append(row);
                }
                std::wstring now{rows[i].Stringify()};
                if (now == made->keys[i]) continue;
                made->keys[i] = now;
                auto then = [this, id = str(rows[i], L"id")] { send(L"pick", id); };
                made->rows[i].Child(style == L"chips" ? chip(rows[i], mode, then) : style == L"table" ? line(rows[i], mode, i, then) : entry(rows[i], mode, opt(piece, L"gap").value_or(8), then));
            }
        };
    }

    static UIElement two_lines(hstring const& title, hstring const& under) {
        auto both = column_of(1, {words(title, look.size, 600, look.text)});
        if (!under.empty()) both.Children().Append(small_words(under));
        both.VerticalAlignment(VerticalAlignment::Center);
        return both;
    }

    static Button wide(IInspectable const& content, hstring const& name, bool on, std::function<void()> then) {
        auto button = plain(content, then, name);
        dress(button, on ? white(0.1) : Color{}, white(on ? 0.13 : 0.05), look.text);
        button.HorizontalAlignment(HorizontalAlignment::Stretch);
        return button;
    }

    static UIElement entry(JsonObject const& row, hstring const& mode, double gap, std::function<void()> then) {
        auto on = flag(row, L"selected");
        auto side = column_of(1, {small_words(str(row, L"value"))});
        if (auto badge = obj(row, L"badge")) side.Children().Append(words(str(badge, L"text"), look.small_, 400, look.tone(str(badge, L"tone"))));
        side.VerticalAlignment(VerticalAlignment::Center);
        auto button = wide(across(10, {{mark(str(row, L"letters"), mode, 32), 0}, {two_lines(str(row, L"title"), str(row, L"subtitle")), -1}, {side, 0}}), str(row, L"title") + L", " + str(row, L"subtitle") + L", " + str(row, L"value"), on, then);
        button.Padding({10, gap, 10, gap});
        button.CornerRadius(rounded(4));
        return marked(button, on);
    }

    static UIElement chip(JsonObject const& row, hstring const& mode, std::function<void()> then) {
        auto on = flag(row, L"selected");
        auto button = plain(row_of(7, {mark(str(row, L"letters"), mode, 20), words(str(row, L"title")), words(str(row, L"value"), 12, 400, on ? look.text : look.muted)}), then, str(row, L"title") + L", " + str(row, L"value"));
        dress(button, on && look.filled ? look.accent : look.chip, on && look.filled ? look.accent : hue(L"#363c49"), look.text);
        button.Height(36);
        button.Padding({8, 0, 12, 0});
        button.CornerRadius(rounded(look.corner(36)));
        Grid whole;
        whole.CornerRadius(rounded(look.corner(36)));
        whole.Children().Append(button);
        if (on && !look.filled) {
            auto under = hairline(0);
            under.Height(3);
            under.Background(brush(look.accent));
            under.VerticalAlignment(VerticalAlignment::Bottom);
            under.IsHitTestVisible(false);
            whole.Children().Append(under);
        }
        return whole;
    }

    /// A table's five cells, each in its share of the width.
    static Grid shares(std::vector<UIElement> const& cells) {
        constexpr double SHARES[] = {0.247, 0.125, 0.118, 0.32, 0.19};
        std::vector<std::pair<UIElement, double>> parts;
        for (size_t i = 0; i < cells.size() && i < 5; ++i) {
            auto cell = cells[i].as<FrameworkElement>();
            cell.Margin({12, 0, 12, 0});
            cell.VerticalAlignment(VerticalAlignment::Center);
            if (i == 4) cell.HorizontalAlignment(HorizontalAlignment::Right);
            parts.push_back({cells[i], -SHARES[i]});
        }
        return across(0, parts);
    }

    static UIElement line(JsonObject const& row, hstring const& mode, size_t at, std::function<void()> then) {
        std::vector<UIElement> cells{row_of(8, {mark(str(row, L"letters"), mode, 20), words(str(row, L"title"), 13, 600, look.text)})};
        for (auto const& cell : row.GetNamedArray(L"cells"))
            if (cells.size() < 4) cells.push_back(words(cell.GetString(), 13, 400, look.text));
        auto badge = obj(row, L"badge");
        cells.push_back(words(badge ? str(badge, L"text") : str(row, L"value"), 13, 400, look.text));
        auto on = flag(row, L"selected");
        auto button = wide(shares(cells), str(row, L"title") + L", " + str(row, L"subtitle") + L", " + str(row, L"value"), on, then);
        auto back = on ? look.filled ? look.accent : faded(look.accent, 0.16) : white(at % 2 ? 0.035 : 0);
        dress(button, back, on ? back : white(0.07), look.text);
        button.CornerRadius({});
        button.Height(30);
        return button;
    }

    void found_rows(StackPanel const& into, std::vector<JsonObject> const& results) {
        hstring group = L"\n";
        for (auto const& result : results) {
            if (str(result, L"group") != group) {
                group = str(result, L"group");
                auto title = small_words(group, 600);
                title.Margin({10, 6, 10, 0});
                into.Children().Append(title);
            }
            auto button = wide(across(10, {{mark({}, str(result, L"icon"), 32), 0}, {two_lines(str(result, L"title"), str(result, L"subtitle")), -1}}), str(result, L"title") + L", " + str(result, L"subtitle"), false, [this, id = str(result, L"id")] { pick_result(id); });
            button.Padding({10, 8, 10, 8});
            button.CornerRadius(rounded(4));
            into.Children().Append(button);
        }
    }

    /// Why there is no list, and what to do about it.
    void list_message(StackPanel const& into, JsonObject const& doc, JsonObject const& list, bool chips) {
        auto error = str(doc, L"error");
        if (error.empty() && str(list, L"phase") == L"loading") {
            ProgressRing ring;
            ring.Width(24);
            ring.Height(24);
            ring.Margin({20, chips ? 6.0 : 20.0, 20, 0});
            return into.Children().Append(ring);
        }
        if (chips) return;
        auto all = str(list, L"showAll");
        auto text = words(error.empty() ? str(list, L"message") : error, look.size, 400, look.muted);
        text.TextWrapping(TextWrapping::Wrap);
        text.Margin({10, 4, 10, 6});
        into.Children().Append(text);
        if (error.empty() && all.empty() && !(str(list, L"phase") == L"failed" && flag(list, L"canRetry"))) return;
        auto button = knob(box_value(error.empty() && !all.empty() ? all : hstring(L"Try again")), Kind::plain, [this, what = std::wstring(!error.empty() ? L"retryFeed" : !all.empty() ? L"showAll" : L"retry")] { send(what); });
        button.Margin({10, 0, 10, 0});
        into.Children().Append(button);
    }

    // -- what is picked

    UIElement photo(JsonObject const& detail, double height, double radius) {
        Border border;
        border.Height(height);
        border.CornerRadius(rounded(radius));
        border.Background(brush(look.fill));
        Grid whole;
        Image image;
        image.Stretch(Media::Stretch::UniformToFill);
        image.HorizontalAlignment(HorizontalAlignment::Center);
        image.VerticalAlignment(VerticalAlignment::Center);
        AutomationProperties::SetName(image, L"Photo of " + str(detail, L"title"));
        load(image, str(detail, L"photo"));
        whole.Children().Append(image);
        if (height >= 80) {
            auto by = caption(detail);
            by.VerticalAlignment(VerticalAlignment::Bottom);
            whole.Children().Append(by);
        }
        border.Child(whole);
        return border;
    }

    /// Who took the photo, and the way to the others.
    Grid caption(JsonObject const& detail) {
        std::vector<std::pair<UIElement, double>> parts;
        auto credit = words(str(detail, L"photoCredit"), 11, 400, white(1));
        if (auto page = str(detail, L"photoLink"); !page.empty()) {
            HyperlinkButton open;
            open.Content(credit);
            open.NavigateUri(winrt::Windows::Foundation::Uri(page));
            open.Padding({});
            parts.push_back({open, -1});
        } else {
            parts.push_back({credit, -1});
        }
        if (auto photos = static_cast<int>(num(detail, L"photos")); photos > 1) {
            auto step = [this](wchar_t const* sign, wchar_t const* name, int by) {
                auto button = plain(icon(sign, 14, white(1)), [this, by] { send(L"photo", {}, L"value", JsonValue::CreateNumberValue(by)); }, name);
                button.Width(28);
                button.Height(28);
                return button;
            };
            auto at = words(to_hstring(static_cast<int>(num(detail, L"photoAt"))) + L"/" + to_hstring(photos), 11, 400, white(1));
            parts.push_back({row_of(2, {step(BACK, L"Previous photo", -1), at, step(NEXT, L"Next photo", 1)}), 0});
        }
        auto row = across(4, parts);
        row.Height(28);
        row.Margin({10, 0, 10, 0});
        return row;
    }

    Button follow(JsonObject const& detail) {
        auto on = flag(detail, L"following");
        auto button = knob(row_of(7, {icon(FOLLOW, 16, look.on_accent), words(on ? L"Following" : L"Follow", look.size, 600, look.on_accent)}), Kind::go, [this] { send(L"follow"); });
        button.HorizontalAlignment(HorizontalAlignment::Stretch);
        AutomationProperties::SetName(button, on ? L"Following" : L"Follow");
        return button;
    }

    UIElement hero(JsonObject const& detail, JsonObject const& piece) {
        auto pictured = !str(detail, L"photo").empty();
        auto height = opt(piece, L"height").value_or(206);
        if (!pictured) height = (std::min)(height, 130.0);
        Grid whole;
        whole.Height(height);
        whole.Background(brush(look.fill));
        if (pictured) whole.Children().Append(photo(detail, height, 0));
        Border shade;
        Media::LinearGradientBrush dark;
        dark.StartPoint({0, 0});
        dark.EndPoint({0, 1});
        for (auto [at, alpha] : {std::pair{0.35, 0.12}, std::pair{1.0, 0.86}}) {
            Media::GradientStop stop;
            stop.Offset(at);
            stop.Color({static_cast<uint8_t>(alpha * 255), 10, 16, 30});
            dark.GradientStops().Append(stop);
        }
        shade.Background(dark);
        shade.IsHitTestVisible(false);
        whole.Children().Append(shade);
        auto under = str(detail, L"subtitle");
        if (auto plate = str(detail, L"registration"); !plate.empty()) under = under + (under.empty() ? L"" : L" · ") + plate;
        auto text = plain(column_of(0, {words(str(detail, L"title"), opt(piece, L"size").value_or(34), 700, look.text, 1.1), words(under, look.small_ + 1, 400, look.text)}), [this] { send(L"details", {}, L"on", on_or_off(true)); }, str(detail, L"title") + L", all details");
        std::vector<std::pair<UIElement, double>> parts{{text, -1}};
        if (detail.HasKey(L"following")) parts.push_back({follow(detail), 0});
        auto row = across(10, parts);
        row.Margin({20, 0, 20, 14});
        row.VerticalAlignment(VerticalAlignment::Bottom);
        for (auto const& part : row.Children()) part.as<FrameworkElement>().VerticalAlignment(VerticalAlignment::Bottom);
        whole.Children().Append(row);
        return whole;
    }

    UIElement title(JsonObject const& detail, JsonObject const& piece) {
        auto plain_ = str(piece, L"style") == L"text";
        std::vector<std::pair<UIElement, double>> parts;
        if (!plain_) {
            auto size = opt(piece, L"width") ? 34.0 : 38.0;
            auto badge = mark(str(detail, L"letters"), str(detail, L"kind"), size);
            if (auto logo = str(detail, L"logo"); !logo.empty()) {
                Image image;
                image.Margin({3, 3, 3, 3});
                badge.Background(brush(white(1)));
                badge.Child(image);
                load(image, logo);
            }
            parts.push_back({badge, 0});
        }
        auto under = plain_ && !str(detail, L"short").empty() ? str(detail, L"short") : str(detail, L"subtitle");
        auto text = column_of(1, {words(str(detail, L"title"), opt(piece, L"size").value_or(look.size + 5), 700, look.text)});
        if (!under.empty()) text.Children().Append(small_words(under));
        for (auto const& badge : arr(detail, L"badges")) text.Children().Append(words(str(badge, L"text"), look.small_, 600, look.tone(str(badge, L"tone"))));
        parts.push_back({plain(text, [this] { send(L"details", {}, L"on", on_or_off(true)); }, str(detail, L"title") + L", all details"), -1});
        return across(10, parts);
    }

    UIElement route(JsonObject const& detail, double size) {
        auto from = obj(detail, L"origin"), to = obj(detail, L"destination");
        auto code = [&](JsonObject const& end, wchar_t const* command) {
            auto text = str(end, L"code");
            auto name = words(text.empty() ? L"\u2013" : text, size, 700, look.text);
            name.TextTrimming(TextTrimming::None);
            auto button = plain(name, [this, command] { send(command); }, str(end, L"city").empty() ? text : str(end, L"city"));
            button.IsEnabled(!text.empty());
            return button;
        };
        auto left = str(detail, L"left");
        auto middle = words(left.empty() ? left : left + L" left");
        middle.HorizontalAlignment(HorizontalAlignment::Center);
        middle.VerticalAlignment(VerticalAlignment::Center);

        auto done = (std::min)((std::max)(num(obj(detail, L"progress") ? obj(detail, L"progress") : detail, L"value"), 0.0), 1.0);
        Border way, behind;
        way.Background(brush(look.accent));
        way.CornerRadius(rounded(2.5));
        auto ahead = across(0, {{way, done > 0 ? -done : 0}, {behind, done < 1 ? done - 1 : 0}});
        ahead.Height(5);
        ahead.CornerRadius(rounded(2.5));
        ahead.Background(brush(white(0.18)));
        AutomationProperties::SetName(ahead, L"Flight progress, " + to_hstring(static_cast<int>(done * 100)) + L" percent");

        auto end = [](JsonObject const& end, TextAlignment side) {
            StackPanel both;
            both.Spacing(1);
            if (auto city = str(end, L"city"); !city.empty()) {
                auto text = small_words(city);
                text.TextAlignment(side);
                both.Children().Append(text);
            }
            if (auto time = str(end, L"time"); !time.empty()) {
                auto text = small_words({});
                text.TextAlignment(side);
                Documents::Run at, note;
                at.Text(str(end, L"note").empty() ? time : time + L" · ");
                note.Text(str(end, L"note"));
                note.Foreground(brush(look.tone(str(end, L"tone"))));
                text.Inlines().Append(at);
                text.Inlines().Append(note);
                both.Children().Append(text);
            }
            return both;
        };
        return column_of(7, {across(10, {{code(from, L"origin"), 0}, {middle, -1}, {code(to, L"destination"), 0}}), ahead, across(8, {{end(from, TextAlignment::Left), -1}, {end(to, TextAlignment::Right), -1}})});
    }

    static UIElement numbers(JsonObject const& detail, JsonObject const& piece) {
        auto style = str(piece, L"style");
        auto all = arr(detail, L"numbers");
        if (style == L"rows")
            for (auto const& fact : arr(detail, L"facts")) all.push_back(fact);
        auto most = style == L"text" ? 3 : static_cast<size_t>(opt(piece, L"most").value_or(4));
        if (all.size() > most) all.resize(most);
        if (style == L"text") {
            std::vector<std::pair<UIElement, double>> parts;
            for (size_t i = 0; i < all.size(); ++i) {
                auto text = words(str(all[i], L"text"), look.size, 600, look.text);
                text.TextAlignment(i == 0 ? TextAlignment::Left : i + 1 == all.size() ? TextAlignment::Right : TextAlignment::Center);
                AutomationProperties::SetName(text, str(all[i], L"title") + L" " + str(all[i], L"text"));
                parts.push_back({text, -1});
            }
            return across(0, parts);
        }
        if (style == L"dials") {
            auto row = row_of(opt(piece, L"gap").value_or(14), {});
            for (auto const& number : all) row.Children().Append(dial(number, opt(piece, L"size").value_or(92)));
            return row;
        }
        if (style == L"rows") {
            StackPanel list;
            for (auto const& number : all) {
                auto row = across(8, {{words(str(number, L"title"), look.size, 400, look.muted), -1}, {words(str(number, L"text"), look.size, 600, look.text), 0}});
                row.Margin({0, 7, 0, 7});
                list.Children().Append(row);
                list.Children().Append(hairline(0.09));
            }
            return list;
        }
        Grid grid;
        grid.ColumnSpacing(8);
        grid.RowSpacing(8);
        for (int i = 0; i < 2; ++i) grid.ColumnDefinitions().Append(ColumnDefinition());
        for (size_t i = 0; i < all.size(); ++i) {
            if (i % 2 == 0) grid.RowDefinitions().Append(RowDefinition());
            Border tile;
            tile.Background(brush(look.fill));
            tile.CornerRadius(rounded(look.tile));
            tile.Padding({12, 9, 12, 9});
            tile.Child(column_of(0, {small_words(str(all[i], L"title")), words(str(all[i], L"text"), opt(piece, L"size").value_or(20), 600, look.text)}));
            Grid::SetRow(tile, static_cast<int>(i / 2));
            Grid::SetColumn(tile, static_cast<int>(i % 2));
            grid.Children().Append(tile);
        }
        return grid;
    }

    static UIElement dial(JsonObject const& number, double size) {
        auto turn = opt(number, L"turn");
        Grid face;
        face.Width(size);
        face.Height(size);
        if (turn) {
            face.Children().Append(drawing(L"<Ellipse Canvas.Left=\"5.5\" Canvas.Top=\"5.5\" Width=\"89\" Height=\"89\" StrokeThickness=\"5\" StrokeDashArray=\"0.3 1.9\" Stroke=\"" + hex(white(0.16)) + L"\"/><Path Data=\"" + PLANE + L"\" Fill=\"" + hex(look.accent) + L"\"><Path.RenderTransform><TransformGroup><TranslateTransform X=\"-12\" Y=\"-12\"/><ScaleTransform ScaleX=\"1.5\" ScaleY=\"1.5\"/><RotateTransform Angle=\"" + std::to_wstring(*turn) + L"\"/><TranslateTransform X=\"50\" Y=\"50\"/></TransformGroup></Path.RenderTransform></Path>", 100, size));
        } else {
            // three quarters of a circle, from the lower left
            auto arc = [](double share, Color c) {
                auto to = (135 + 270 * share) * 3.14159265358979 / 180;
                return L"<Path StrokeThickness=\"5\" StrokeStartLineCap=\"Round\" StrokeEndLineCap=\"Round\" Stroke=\"" + hex(c) + L"\" Data=\"M20.3 79.7A42 42 0 " + (share > 2.0 / 3 ? L"1" : L"0") + L" 1 " + std::to_wstring(50 + 42 * std::cos(to)) + L" " + std::to_wstring(50 + 42 * std::sin(to)) + L"\"/>";
            };
            auto share = (std::min)((std::max)(num(number, L"share"), 0.0), 1.0);
            face.Children().Append(drawing(arc(1, white(0.16)) + (share > 0.005 ? arc(share, look.accent) : L""), 100, size));
            auto value = words(str(number, L"value"), std::round(size * 0.2), 700, look.text, 1.1);
            auto unit = words(str(number, L"unit"), 12, 400, look.muted, 1.1);
            for (auto const& text : {value, unit}) text.HorizontalAlignment(HorizontalAlignment::Center);
            auto both = column_of(0, {value, unit});
            both.VerticalAlignment(VerticalAlignment::Center);
            face.Children().Append(both);
        }
        auto label = words(turn ? str(number, L"title") + L" " + str(number, L"value") : str(number, L"title"), (std::min)(look.small_, 12.0), 400, look.muted);
        label.HorizontalAlignment(HorizontalAlignment::Center);
        label.TextTrimming(TextTrimming::None);
        auto whole = column_of(4, {face, label});
        whole.Width(size);
        AutomationProperties::SetName(whole, str(number, L"title") + L" " + str(number, L"text"));
        return whole;
    }

    /// The altitude over the flight, read by pointing at it.
    static UIElement chart(JsonObject const& now, double height) {
        auto empty = str(now, L"empty");
        auto zone = empty.empty() ? str(now, L"zone") : empty;
        auto reading = small_words(zone);
        auto head = across(8, {{words(L"Altitude", look.size, 600, look.text), -1}, {reading, 0}});
        auto points = arr(now, L"points");
        if (!empty.empty() || points.empty()) return head;
        Canvas plot, ticks;
        plot.Height(height);
        plot.Background(brush({}));  // for the pointer to land on
        ticks.Height(look.small_ * 1.35);
        AutomationProperties::SetName(plot, L"Altitude. " + str(now, L"summary"));
        auto from = num(points.front(), L"t"), span = (std::max)(num(points.back(), L"t") - from, 1.0), top = (std::max)(num(now, L"top"), 1.0);
        plot.SizeChanged([points, now, ticks, height, from, span, top, c = look](IInspectable const& sender, SizeChangedEventArgs const& args) {
            Context context;
            auto plot = sender.as<Canvas>();
            double width = args.NewSize().Width;
            plot.Children().Clear();
            for (int i = 1; i < 3; ++i) {
                auto line = hairline(0.12);
                line.Width(width);
                Canvas::SetTop(line, height * i / 3);
                plot.Children().Append(line);
            }
            Media::PointCollection path, area;
            area.Append({0, static_cast<float>(height)});
            for (auto const& p : points) {
                winrt::Windows::Foundation::Point at{static_cast<float>((num(p, L"t") - from) / span * width), static_cast<float>(height * (1 - num(p, L"altitude") / top))};
                path.Append(at);
                area.Append(at);
            }
            area.Append({static_cast<float>(width), static_cast<float>(height)});
            Shapes::Polygon under;
            under.Points(area);
            under.Fill(brush(faded(c.accent, 0.25)));
            plot.Children().Append(under);
            Shapes::Polyline curve;
            curve.Points(path);
            curve.Stroke(brush(c.accent));
            curve.StrokeThickness(2);
            curve.StrokeLineJoin(Media::PenLineJoin::Round);
            plot.Children().Append(curve);
            Shapes::Ellipse dot;
            dot.Width(8);
            dot.Height(8);
            dot.Fill(brush(c.accent));
            dot.Visibility(Visibility::Collapsed);
            plot.Children().Append(dot);
            // each time in the middle of its place, those that would touch the one before left out
            ticks.Children().Clear();
            auto end = -1.0;
            for (auto const& tick : arr(now, L"xTicks")) {
                auto text = words(str(tick, L"text"), c.small_, 400, c.muted);
                double wide = measure(text).Width;
                auto x = (std::max)(0.0, (std::min)((num(tick, L"at") - from) / span * width - wide / 2, width - wide));
                if (x < end) continue;
                Canvas::SetLeft(text, x);
                ticks.Children().Append(text);
                end = x + wide + 1;
            }
        });
        plot.PointerMoved([points, reading, height, from, span, top](IInspectable const& sender, Input::PointerRoutedEventArgs const& args) {
            auto plot = sender.as<Canvas>();
            auto width = plot.ActualWidth();
            auto t = from + args.GetCurrentPoint(plot).Position().X / (std::max)(width, 1.0) * span;
            auto const& near_ = *std::min_element(points.begin(), points.end(), [t](auto const& a, auto const& b) { return std::abs(num(a, L"t") - t) < std::abs(num(b, L"t") - t); });
            reading.Text(str(near_, L"text"));
            if (plot.Children().Size() == 0) return;
            auto dot = plot.Children().GetAt(plot.Children().Size() - 1);
            Canvas::SetLeft(dot, (num(near_, L"t") - from) / span * width - 4);
            Canvas::SetTop(dot, height * (1 - num(near_, L"altitude") / top) - 4);
            dot.Visibility(Visibility::Visible);
        });
        plot.PointerExited([reading, zone](IInspectable const& sender, auto&&) {
            auto plot = sender.as<Canvas>();
            reading.Text(zone);
            if (plot.Children().Size() > 0) plot.Children().GetAt(plot.Children().Size() - 1).Visibility(Visibility::Collapsed);
        });
        return column_of(5, {head, plot, ticks});
    }

    /// Where it left, where it is, where it lands.
    static UIElement timeline(std::vector<JsonObject> const& steps) {
        StackPanel list;
        for (size_t i = 0; i < steps.size(); ++i) {
            auto const& step = steps[i];
            auto state = str(step, L"state");
            auto last = i + 1 == steps.size();
            Grid side;
            if (!last) {
                Border line;
                line.Width(3);
                line.Margin({0, 10, 0, -10});
                line.Background(brush(state == L"ahead" ? white(0.22) : look.accent));
                side.Children().Append(line);
            }
            Border dot;
            auto size = state == L"now" ? 20.0 : 14.0;
            dot.Width(size);
            dot.Height(size);
            dot.CornerRadius(rounded(size / 2));
            dot.VerticalAlignment(VerticalAlignment::Top);
            dot.Margin({0, 3, 0, 0});
            if (state == L"ahead") {
                dot.Background(brush(hue(L"#0c1224")));
                dot.BorderBrush(brush(hue(L"#8c97a8")));
                dot.BorderThickness({3, 3, 3, 3});
            } else {
                dot.Background(brush(look.accent));
            }
            if (state == L"now") dot.Child(icon(PLANE, 14, look.on_accent));
            side.Children().Append(dot);

            auto text = column_of(1, {across(8, {{words(str(step, L"title"), look.size + 1, 600, look.text), -1}, {words(str(step, L"value"), look.size + 1, 600, look.text), 0}})});
            auto note = str(step, L"note"), rest = str(step, L"rest");
            if (!note.empty() || !rest.empty()) {
                auto under = words({}, look.small_ + 1, 400, look.muted);
                Documents::Run first, second;
                first.Text(note);
                first.Foreground(brush(look.tone(str(step, L"tone"))));
                second.Text((note.empty() || rest.empty() ? L"" : L" · ") + rest);
                under.Inlines().Append(first);
                under.Inlines().Append(second);
                text.Children().Append(under);
            }
            text.Margin({0, 0, 0, last ? 0.0 : 16.0});
            list.Children().Append(across(12, {{side, 24}, {text, -1}}));
        }
        return list;
    }

    static UIElement earlier(std::vector<JsonObject> const& rows, size_t most) {
        auto list = column_of(0, {words(L"Before this flight", look.size, 600, look.text)});
        list.Children().GetAt(0).as<FrameworkElement>().Margin({0, 0, 0, 4});
        for (size_t i = 0; i < rows.size() && i < most; ++i) {
            list.Children().Append(hairline(0.1));
            auto row = across(10, {{words(str(rows[i], L"title"), look.size, 600, look.text), 56}, {words(str(rows[i], L"note"), look.size, 400, look.muted), -1}, {words(str(rows[i], L"value"), look.size, 400, look.tone(str(rows[i], L"tone"))), 0}});
            row.Margin({0, 7, 0, 7});
            list.Children().Append(row);
        }
        return list;
    }

    UIElement actions(JsonObject const& detail, double most) {
        std::vector<std::pair<UIElement, double>> parts;
        auto flight = str(detail, L"kind") == L"flight";
        if (detail.HasKey(L"following") && detail.Lookup(L"following").ValueType() == JsonValueType::Boolean) parts.push_back({follow(detail), -1});
        if (flag(detail, L"canShow")) parts.push_back({knob(box_value(L"Show on map"), Kind::go, [this] { send(L"showAirport"); }), -1});
        if (flight)
            for (auto [name, tab] : {std::pair{L"Route", L"route"}, std::pair{L"Aircraft", L"aircraft"}}) parts.push_back({knob(box_value(name), Kind::plain, [this, tab] { send(L"tab", tab); }), 0});
        if (most > 3 || !flight) {
            MenuFlyout menu;
            auto add = [&](hstring const& text, std::function<void()> then, bool enabled = true) {
                MenuFlyoutItem item;
                item.Text(text);
                item.IsEnabled(enabled);
                item.Click([then](auto&&, auto&&) { then(); });
                menu.Items().Append(item);
            };
            if (flight) {
                add(L"All details", [this] { send(L"details", {}, L"on", on_or_off(true)); });
                add(L"Earlier flights", [this] { send(L"tab", L"history"); });
            }
            if (flag(detail, L"canReload")) add(L"Reload", [this] { send(L"reload"); }, !flag(detail, L"reloading"));
            if (auto to = obj(detail, L"link")) add(str(to, L"title"), [url = str(to, L"url")] { winrt::Windows::System::Launcher::LaunchUriAsync(winrt::Windows::Foundation::Uri(url)); });
            if (menu.Items().Size() > 0) {
                auto more = tool(icon(MORE), L"More", [] {}, Kind::plain);
                more.Flyout(menu);
                parts.push_back({more, 0});
            }
        }
        return across(8, parts);
    }

    // -- the map

    void map_buttons(Slot& slot, JsonObject const& piece) {
        auto tilt = words(L"3D", look.size, 600, look.text);
        Media::RotateTransform turn;
        auto most = opt(piece, L"most").value_or(5);
        slot.make = [=, this](auto&&) {
            StackPanel all;
            if (str(piece, L"style") != L"tall") all.Orientation(Orientation::Horizontal);
            all.Spacing(opt(piece, L"gap").value_or(2));
            all.Children().Append(tool(icon(MAP), L"Map style and settings", [this] { open_settings(); }));
            all.Children().Append(tool(tilt, L"Tilt (T)", [this] { send(L"tilt"); }));
            if (most > 2) {
                auto needle = icon(COMPASS);
                turn.CenterX(9);
                turn.CenterY(9);
                needle.RenderTransform(turn);
                all.Children().Append(tool(needle, L"North up (N)", [this] { send(L"north"); }));
            }
            if (most > 3) {
                all.Children().Append(tool(icon(PLUS), L"Zoom in (+)", [this] { send(L"zoom", {}, L"value", JsonValue::CreateNumberValue(1)); }));
                all.Children().Append(tool(icon(MINUS), L"Zoom out (-)", [this] { send(L"zoom", {}, L"value", JsonValue::CreateNumberValue(-1)); }));
            }
            return all;
        };
        slot.each = [=](JsonObject const& doc) {
            put(tilt, flag(doc, L"tilted") ? L"2D" : L"3D");
            turn.Angle(-num(doc, L"bearing"));
        };
    }

    /// An update, a map that stopped.
    void show_notices(JsonObject const& doc) {
        // the list says what went wrong itself, where there is one
        auto listed = false;
        for (auto const& panel : arr(obj(doc, L"layout"), L"panels"))
            for (auto const& piece : arr(panel, L"pieces")) listed = listed || (str(piece, L"piece") == L"list" && str(piece, L"style") != L"chips");
        auto error = listed ? hstring{} : str(doc, L"error");
        std::wstring shape = raw(doc, L"notices") + std::wstring(error);
        if (shape == notices_shape) return;
        notices_shape = shape;
        auto into = notices;
        into.Children().Clear();
        if (!error.empty()) {
            InfoBar bar;
            bar.Message(error);
            bar.Severity(InfoBarSeverity::Error);
            bar.IsClosable(false);
            Button retry;
            retry.Content(box_value(L"Try again"));
            retry.Click([this](auto&&, auto&&) { send(L"retryFeed"); });
            bar.ActionButton(retry);
            bar.IsOpen(true);
            into.Children().Append(bar);
        }
        for (auto const& n : arr(doc, L"notices")) {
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
        if (!speeds) return key_island.show(false);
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
        key_island.show(true);
    }

    /// The card beside the pointer, on its other side where it would leave the window.
    void show_hover(JsonObject const& card) {
        #ifdef DEBUG
        if (posing && !card) return;
        #endif
        auto bridge = hover_island.source.SiteBridge();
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

    // -- the rest of the details

    /// A line of the details: what it says, and the command a click on it sends.
    struct Fact {
        hstring label, note, value, extra, tone, command, id;
        bool dim = false;
        hstring url;
        JsonObject swatch{nullptr};
    };

    /// Everything else there is to know, under headings of its own.
    void sections(Slot& slot) {
        struct Made {
            StackPanel into{nullptr};
            std::vector<Row> facts;
            std::wstring shape, table;
            Expander points{nullptr};
        };
        auto made = std::make_shared<Made>();
        slot.make = [made](auto&&) {
            *made = {};
            made->into = StackPanel();
            made->into.Spacing(6);
            return made->into;
        };
        slot.each = [this, made](JsonObject const& doc) {
            auto detail = obj(doc, L"detail");
            if (!detail) return;
            // the controls are made again only when the shape of what is shown changes
            std::vector<std::pair<hstring, std::vector<Fact>>> all;
            for (auto const& section : arr(detail, L"sections")) {
                std::vector<Fact> lines;
                for (auto const& r : arr(section, L"rows")) lines.push_back({str(r, L"label"), str(r, L"note"), str(r, L"value"), {}, str(r, L"tone"), str(r, L"do"), str(r, L"id"), flag(r, L"dim"), str(r, L"url"), obj(r, L"swatch")});
                if (auto note = str(section, L"note"); !note.empty()) lines.push_back({{}, note});
                if (!lines.empty()) all.push_back({str(section, L"title"), lines});
            }
            auto board = obj(detail, L"board");
            if (board) {
                std::vector<Fact> lines;
                for (auto const& r : arr(board, L"rows")) {
                    auto note = str(r, L"subtitle") + (str(r, L"note").empty() ? hstring{} : L"\n" + str(r, L"note"));
                    lines.push_back({str(r, L"time") + L"  " + str(r, L"title"), note, str(r, L"day"), str(r, L"status"), str(r, L"tone"), flag(r, L"enabled") ? L"boardPick" : L"", str(r, L"id")});
                }
                auto phase = str(board, L"phase");
                if (phase == L"loading") lines.push_back({L"Loading…"});
                if (phase == L"empty") lines.push_back({L"No flights listed."});
                if (phase == L"failed") lines.push_back({L"Couldn't load the board. Try again", {}, {}, {}, {}, L"boardRetry"});
                if (flag(board, L"more")) lines.push_back({flag(board, L"busy") ? L"Loading…" : L"Show more", {}, {}, {}, {}, L"boardMore"});
                all.push_back({str(board, L"mode") == L"arrivals" ? L"Arrivals" : L"Departures", lines});
            }
            auto tabs = arr(detail, L"tabs");
            auto tab = str(detail, L"tab");
            auto chart = tabs.empty() ? nullptr : obj(detail, L"chart");
            auto save = chart ? obj(chart, L"export") : nullptr;
            std::wstring shape = raw(detail, L"id") + raw(detail, L"tabs") + raw(detail, L"tab") + raw(detail, L"note") + (chart ? L"c" : L"") + (save ? raw(save, L"enabled") : L"");
            for (auto const& [title, lines] : all) {
                shape += L"\n#" + title;
                for (auto const& line : lines) shape += L"\n" + line.command + L"|" + line.id + L"|" + line.url;
            }
            auto into = made->into.Children();
            if (shape != made->shape) {
                made->shape = shape;
                made->facts.clear();
                made->table.clear();
                into.Clear();
                if (!tabs.empty()) into.Append(segments(tabs, tab, L"tab"));
                if (chart) {
                    made->points = Expander();
                    made->points.Header(box_value(L"Table"));
                    made->points.HorizontalAlignment(HorizontalAlignment::Stretch);
                    made->points.HorizontalContentAlignment(HorizontalAlignment::Stretch);
                    into.Append(made->points);
                }
                if (save) {
                    DropDownButton button;
                    button.Content(box_value(str(save, L"title")));
                    button.IsEnabled(flag(save, L"enabled"));
                    ToolTipService::SetToolTip(button, box_value(str(save, L"hint")));
                    MenuFlyout menu;
                    for (auto const& format : arr(save, L"formats")) {
                        MenuFlyoutItem item;
                        item.Text(str(format, L"title") + L" \u2013 " + str(format, L"hint"));
                        item.Click([this, id = str(format, L"id")](auto&&, auto&&) { send(L"export", id); });
                        menu.Items().Append(item);
                    }
                    button.Flyout(menu);
                    into.Append(button);
                }
                if (auto note = str(detail, L"note"); !note.empty()) into.Append(remark(note));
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
                    into.Append(which);
                }
                for (auto const& [title, lines] : all) {
                    if (!title.empty()) into.Append(heading(title));
                    for (auto const& line : lines) {
                        Row row;
                        if (line.swatch) into.Append(swatch(line.swatch));
                        if (!line.url.empty()) {
                            HyperlinkButton button;
                            button.Content(row.root);
                            button.NavigateUri(winrt::Windows::Foundation::Uri(line.url));
                            into.Append(button);
                        } else if (line.command.empty()) {
                            into.Append(row.root);
                        } else {
                            auto button = wide(row.root, line.label, false, [this, command = line.command, id = line.id] { send(command, id); });
                            button.CornerRadius(rounded(4));
                            into.Append(button);
                        }
                        made->facts.push_back(row);
                    }
                }
            }
            if (chart) point_table(made->points, chart, made->table);
            size_t at = 0;
            for (auto const& [title, lines] : all)
                for (auto const& line : lines) {
                    auto& row = made->facts[at++];
                    row.set(line.label, line.note, line.value, line.extra);
                    paint(line.extra.empty() ? row.c : row.d, line.tone);
                    row.root.Opacity(line.dim ? 0.55 : 1.0);
                    AutomationProperties::SetName(row.root, line.label + L" " + line.value + L" " + line.extra + (line.label.empty() ? line.note : hstring{}));
                }
        };
    }

    /// The altitude over the flight in figures.
    static void point_table(Expander const& into, JsonObject const& chart, std::wstring& shape) {
        auto now = raw(chart, L"rows");
        if (now == shape) return;
        shape = now;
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
        fill_row(chart.GetNamedArray(L"columns"));
        for (auto const& cells : chart.GetNamedArray(L"rows")) fill_row(cells.GetArray());
        into.Content(table);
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
            send(L"pick", str(listed[0], L"id"));
        } else if (obj(doc, L"detail")) {
            rehearsed = true;
            if (then == L"whole") send(L"details", {}, L"on", JsonValue::CreateBooleanValue(true));
            else if (then != L"detail") send(L"tab", hstring(then));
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
        if (message.HasKey(L"hover")) g_host->show_hover(obj(message, L"hover"));
        else if (message.HasKey(L"look")) g_host->show(message);
        else g_host->show_point(message);
    });
    g_host->busy = false;
}

/// A message before the window gets it: Tab, the arrows and shortcuts inside the islands.
extern "C" __declspec(dllexport) bool rustradar_native_message(const MSG* message) {
    if (!g_host) return false;
    auto took = false;
    guarded([&] { took = g_host->shortcut(*message); });
    return took || ContentPreTranslateMessage(message);
}
