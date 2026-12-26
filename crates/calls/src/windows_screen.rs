//! Экран и окна Windows. Библиотека звонков снимать их не умеет, поэтому снимаем сами: система
//! отдаёт картинку прямо в видеокарту, та уменьшает её и переводит в I420, а в память попадает
//! только готовый кадр.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use p2c_shared::VideoSource;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetShellWindow, GetWindowLongPtrW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, MONITORINFOF_PRIMARY,
    WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, Interface, PCSTR, factory, s};

use crate::{Capture, FrameSource, VideoFrame, VideoInput, VideoSize};

/// Неподвижный экран система повторно не присылает. Повторяем сами, иначе новый зритель
/// увидел бы черноту.
const REPEAT: Duration = Duration::from_millis(250);
/// Как часто проверять, на месте ли то, что показываем.
const CHECK: Duration = Duration::from_millis(500);
/// Как часто заглядывать за новым кадром, когда ему пора появиться.
const GLANCE: Duration = Duration::from_millis(2);
const FIRST_FRAME: Duration = Duration::from_secs(5);
const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
/// Больше окон в списке уже не помогает выбрать.
const MOST_WINDOWS: usize = 40;

// ---------------------------------------------------------------- что можно показать

struct Monitor {
    handle: HMONITOR,
    name: String,
    main: bool,
    width: i32,
    height: i32,
}

pub(crate) fn sources() -> Vec<VideoSource> {
    let monitors = monitors();
    let only = monitors.len() == 1;
    let screens = (1..).zip(monitors).map(|(number, monitor)| {
        let size = format!("{}×{}", monitor.width, monitor.height);
        let name = match (only, monitor.main) {
            (true, _) => format!("Весь экран, {size}"),
            (_, true) => format!("Экран {number}, {size}, основной"),
            _ => format!("Экран {number}, {size}"),
        };
        VideoSource { id: format!("monitor:{}", monitor.name), name }
    });
    let windows = windows().into_iter().map(|(window, title)| VideoSource {
        id: format!("window:{}", window.0 as usize),
        name: title,
    });
    screens.chain(windows).collect()
}

/// Основной экран первый: чаще всего показывают его.
fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn add(handle: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: сюда приходит список, который живёт до конца перечисления.
        let list = unsafe { &mut *(list.0 as *mut Vec<Monitor>) };
        let mut about = MONITORINFOEXW::default();
        about.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: структура начинается с MONITORINFO, а её полный размер указан.
        let known = unsafe { GetMonitorInfoW(handle, (&raw mut about).cast::<MONITORINFO>()) };
        if known.as_bool() {
            let area = about.monitorInfo.rcMonitor;
            list.push(Monitor {
                handle,
                name: text(&about.szDevice),
                main: about.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                width: area.right - area.left,
                height: area.bottom - area.top,
            });
        }
        true.into()
    }
    let mut list: Vec<Monitor> = Vec::new();
    // SAFETY: список живёт дольше перечисления.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut list as isize)) };
    list.sort_by(|a, b| b.main.cmp(&a.main).then_with(|| a.name.cmp(&b.name)));
    list
}

/// Окна в том порядке, в каком они лежат на экране: верхние первыми.
fn windows() -> Vec<(HWND, String)> {
    unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
        // SAFETY: сюда приходит список, который живёт до конца перечисления.
        let list = unsafe { &mut *(list.0 as *mut Vec<(HWND, String)>) };
        if let Some(title) = title(window) {
            list.push((window, title));
        }
        (list.len() < MOST_WINDOWS).into()
    }
    let mut list: Vec<(HWND, String)> = Vec::new();
    // SAFETY: список живёт дольше перечисления. Ошибкой система называет и досрочный конец.
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut list as isize)) };
    list
}

/// Название окна, если его видно и показать его имеет смысл.
fn title(window: HWND) -> Option<String> {
    let mut process = 0;
    let mut hidden = 0u32;
    let mut title = [0; 200];
    // SAFETY: окно могло уже закрыться, тогда вызовы вернут ноль или ошибку.
    let length = unsafe {
        if window == GetShellWindow() || !IsWindowVisible(window).as_bool() {
            return None;
        }
        // Свёрнутое окно система не рисует.
        if IsIconic(window).as_bool()
            || GetWindowLongPtrW(window, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as isize != 0
        {
            return None;
        }
        GetWindowThreadProcessId(window, Some(&mut process));
        // Приложения из магазина держат наготове невидимые окна.
        let size = size_of::<u32>() as u32;
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut hidden).cast(), size);
        GetWindowTextW(window, &mut title)
    };
    let title = String::from_utf16_lossy(&title[..length.max(0) as usize]);
    let title = title.trim();
    let fits = hidden == 0 && process != std::process::id() && !title.is_empty();
    fits.then(|| title.to_owned())
}

fn text(wide: &[u16]) -> String {
    String::from_utf16_lossy(wide.split(|c| *c == 0).next().unwrap_or_default())
}

fn window(id: &str) -> Option<HWND> {
    let number = id.strip_prefix("window:")?.parse::<usize>().ok()?;
    Some(HWND(number as *mut c_void))
}

fn exists(id: &str) -> bool {
    match window(id) {
        // SAFETY: функция принимает любое число и говорит, окно ли это.
        Some(window) => unsafe { IsWindow(Some(window)) }.as_bool(),
        None => monitors().iter().any(|monitor| id.strip_prefix("monitor:") == Some(&monitor.name)),
    }
}

fn find(id: &str) -> Result<GraphicsCaptureItem> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    if let Some(name) = id.strip_prefix("monitor:") {
        let monitor = monitors().into_iter().find(|monitor| monitor.name == name);
        let monitor = monitor.context("этого экрана больше нет")?;
        // SAFETY: экран только что нашёлся; если он исчез, вернётся ошибка.
        return Ok(unsafe { interop.CreateForMonitor(monitor.handle) }?);
    }
    let window = window(id).context("неизвестный источник")?;
    // SAFETY: закрытое окно вернёт ошибку.
    unsafe { interop.CreateForWindow(window) }.context("этого окна больше нет")
}

// ---------------------------------------------------------------- съёмка

pub(crate) struct ScreenCapture {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl ScreenCapture {
    /// Возвращается, когда получен первый кадр. `ended` зовут, если показ прервался сам.
    pub(crate) fn start(
        input: VideoInput,
        deliver: impl FnMut(VideoFrame) + Send + 'static,
        ended: impl FnOnce() + Send + 'static,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new().name("screen".into()).spawn(move || {
            let mut ready = Some(ready);
            let result = film(&stopped, &input, &mut ready, deliver);
            match (ready, result) {
                (Some(ready), Err(error)) => drop(ready.send(Err(error))),
                (Some(_), Ok(())) => {}
                (None, result) => {
                    if let Err(error) = result {
                        tracing::warn!("экран: {error:#}");
                    }
                    if !stopped.load(Relaxed) {
                        ended();
                    }
                }
            }
        })?;
        let capture = Self { stop, thread: Some(thread) };
        started.recv().map_err(|_| anyhow!("съёмка прервалась"))??;
        Ok(capture)
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Без этого система выгрузила бы библиотеку съёмки вместе с последним потоком, который ею
/// пользовался, а ссылки на неё остались бы — и следующий стрим уронил бы приложение.
fn keep_com_alive() -> Result<()> {
    static ALIVE: OnceLock<()> = OnceLock::new();
    if ALIVE.get().is_none() {
        // SAFETY: вызов без условий; отпускать до конца программы не будем намеренно.
        unsafe { CoIncrementMTAUsage() }?;
        let _ = ALIVE.set(());
    }
    Ok(())
}

/// Останавливает съёмку, даже если что-то пошло не так.
struct Session(Direct3D11CaptureFramePool, GraphicsCaptureSession);

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.1.Close();
        let _ = self.0.Close();
    }
}

fn film(
    stop: &AtomicBool,
    input: &VideoInput,
    ready: &mut Option<mpsc::Sender<Result<()>>>,
    mut deliver: impl FnMut(VideoFrame),
) -> Result<()> {
    keep_com_alive()?;
    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        bail!("нужна Windows 10 версии 1903 или новее");
    }
    let item = find(&input.device)?;
    let mut size = item.Size()?;
    let mut painter = Painter::new()?;
    // Библиотека съёмки пользуется той же видеокартой из своих потоков.
    let shared = painter.context.cast::<ID3D11Multithread>()?;
    // SAFETY: вызов без условий; прежнее значение не нужно.
    let _ = unsafe { shared.SetMultithreadProtected(true) };
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&painter.shared, FORMAT, 2, size)?;
    let session = Session(pool.clone(), pool.CreateCaptureSession(&item)?);
    // Рамку вокруг экрана разрешают убрать только новые версии системы.
    let _ = session.1.SetIsBorderRequired(false);
    session.1.StartCapture()?;

    let began = Instant::now();
    let tick = Duration::from_secs(1) / u32::from(input.size.fps.max(1));
    let mut next = Instant::now();
    let mut checked = Instant::now();
    let mut last: Option<(VideoFrame, Instant)> = None;
    while !stop.load(Relaxed) {
        // Экран обновляется не в такт с нами. Ждём чуть меньше положенного, а дальше
        // заглядываем часто: иначе то и дело пропадал бы кадр и движение дёргалось.
        let ready_at = next.checked_sub(tick / 4).unwrap_or(next);
        thread::sleep(ready_at.saturating_duration_since(Instant::now()).max(GLANCE));
        // Сама система о закрытом окне сообщает не всегда.
        if checked.elapsed() >= CHECK {
            checked = Instant::now();
            if !exists(&input.device) {
                return Ok(());
            }
        }
        // Из накопившихся кадров нужен только свежий.
        let fresh = std::iter::from_fn(|| pool.TryGetNextFrame().ok()).last();
        if let Some(fresh) = fresh {
            let content = fresh.ContentSize()?;
            if content != size && content.Width > 0 && content.Height > 0 {
                size = content;
                drop(fresh);
                pool.Recreate(&painter.shared, FORMAT, 2, size)?;
                continue;
            }
            let now = Instant::now();
            next = if now < next + tick { next + tick } else { now + tick };
            let frame = painter.paint(&fresh, size, input.size)?;
            deliver(frame.clone());
            last = Some((frame, Instant::now()));
            if let Some(ready) = ready.take() {
                let _ = ready.send(Ok(()));
            }
        } else if let Some((frame, sent)) = &mut last {
            if sent.elapsed() >= REPEAT {
                deliver(frame.clone());
                *sent = Instant::now();
            }
        } else if began.elapsed() > FIRST_FRAME {
            bail!("система не отдала картинку");
        }
    }
    Ok(())
}

/// Размер кадра: вписан в желаемый, чётный и не больше самого экрана.
fn fit(from: SizeInt32, into: VideoSize) -> (u32, u32) {
    let (width, height) = (from.Width.max(2) as f64, from.Height.max(2) as f64);
    let scale = (f64::from(into.width) / width).min(f64::from(into.height) / height).min(1.0);
    let even = |side: f64| ((side * scale).round() as u32 & !1).max(2);
    (even(width), even(height))
}

/// На сколько текселей отступить каждой из четырёх проб, чтобы охватить всю уменьшаемую точку.
fn spread(ratio: f32) -> f32 {
    (ratio / 4.0).min((ratio - 1.0) / 2.0).max(0.0)
}

#[repr(C)]
struct Pass {
    weights: [f32; 4],
    used: [f32; 2],
    spread: [f32; 2],
}

/// BT.601, ограниченный диапазон: тот же, в котором приложение рисует чужие кадры.
const WEIGHTS: [[f32; 4]; 3] = [
    [0.2568, 0.5041, 0.0979, 16.0 / 255.0],
    [-0.1482, -0.2910, 0.4392, 128.0 / 255.0],
    [0.4392, -0.3678, -0.0714, 128.0 / 255.0],
];

struct Plane {
    width: u32,
    height: u32,
    target: ID3D11Texture2D,
    view: ID3D11RenderTargetView,
    copy: ID3D11Texture2D,
}

struct Painter {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// Та же видеокарта на языке системы съёмки.
    shared: IDirect3DDevice,
    pass: ID3D11Buffer,
    planes: Vec<Plane>,
}

impl Painter {
    fn new() -> Result<Self> {
        let (device, context) = video_card()?;
        let shared = device.cast::<IDXGIDevice>()?;
        // SAFETY: дальше в этом блоке все указатели ведут на живые локальные значения, а
        // размеры взяты у них же.
        unsafe {
            let shared = CreateDirect3D11DeviceFromDXGIDevice(&shared)?.cast()?;
            let (cover, plane) =
                (compile(s!("cover"), s!("vs_4_0"))?, compile(s!("plane"), s!("ps_4_0"))?);
            let (mut vertex, mut pixel, mut sampler, mut pass) = (None, None, None, None);
            device.CreateVertexShader(bytes(&cover), None, Some(&mut vertex))?;
            device.CreatePixelShader(bytes(&plane), None, Some(&mut pixel))?;
            let smooth = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                ..Default::default()
            };
            device.CreateSamplerState(&smooth, Some(&mut sampler))?;
            let about = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Pass>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            device.CreateBuffer(&about, None, Some(&mut pass))?;
            let pass = pass.context("видеокарта не дала памяти")?;
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&vertex.context("нет шейдера")?, None);
            context.PSSetShader(&pixel.context("нет шейдера")?, None);
            context.PSSetSamplers(0, Some(&[sampler]));
            context.VSSetConstantBuffers(0, Some(&[Some(pass.clone())]));
            context.PSSetConstantBuffers(0, Some(&[Some(pass.clone())]));
            Ok(Self { device, context, shared, pass, planes: Vec::new() })
        }
    }

    fn paint(
        &mut self,
        frame: &Direct3D11CaptureFrame,
        size: SizeInt32,
        into: VideoSize,
    ) -> Result<VideoFrame> {
        let surface: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        // SAFETY: поверхность кадра — это текстура той же видеокарты.
        let texture: ID3D11Texture2D = unsafe { surface.GetInterface() }?;
        self.convert(&texture, size, into)
    }

    fn convert(
        &mut self,
        texture: &ID3D11Texture2D,
        size: SizeInt32,
        into: VideoSize,
    ) -> Result<VideoFrame> {
        let (width, height) = fit(size, into);
        if self.planes.first().is_none_or(|plane| (plane.width, plane.height) != (width, height)) {
            let half = (width / 2, height / 2);
            let planes = [(width, height), half, half].map(|(w, h)| self.plane(w, h));
            self.planes = planes.into_iter().collect::<Result<_>>()?;
        }
        let context = &self.context;
        let mut data = Vec::with_capacity((width * height * 3 / 2) as usize);
        // SAFETY: указатели ведут на живые локальные значения, а строки копии читаются в
        // пределах того, что сообщила видеокарта.
        unsafe {
            let mut about = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut about);
            let mut view = None;
            self.device.CreateShaderResourceView(texture, None, Some(&mut view))?;
            context.PSSetShaderResources(0, Some(&[view]));
            let (full_width, full_height) = (about.Width as f32, about.Height as f32);
            let (used_width, used_height) = (size.Width as f32, size.Height as f32);
            for (plane, weights) in self.planes.iter().zip(WEIGHTS) {
                let pass = Pass {
                    weights,
                    used: [used_width / full_width, used_height / full_height],
                    spread: [
                        spread(used_width / plane.width as f32) / full_width,
                        spread(used_height / plane.height as f32) / full_height,
                    ],
                };
                context.UpdateSubresource(&self.pass, 0, None, (&raw const pass).cast(), 0, 0);
                context.OMSetRenderTargets(Some(&[Some(plane.view.clone())]), None);
                context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: plane.width as f32,
                    Height: plane.height as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                context.Draw(3, 0);
                context.CopyResource(&plane.copy, &plane.target);
            }
            // Кадр надо вернуть системе, а связанный с проходом он остался бы занят.
            context.PSSetShaderResources(0, Some(&[None]));
            for plane in &self.planes {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context.Map(&plane.copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                for row in 0..plane.height as usize {
                    let start = mapped.pData.cast::<u8>().add(row * mapped.RowPitch as usize);
                    data.extend_from_slice(std::slice::from_raw_parts(start, plane.width as usize));
                }
                context.Unmap(&plane.copy, 0);
            }
        }
        Ok(VideoFrame {
            source: FrameSource::Own(Capture::Screen),
            width,
            height,
            rotation: 0,
            data,
        })
    }

    fn plane(&self, width: u32, height: u32) -> Result<Plane> {
        let target = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let copy = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..target
        };
        let (mut drawn, mut copied, mut view) = (None, None, None);
        // SAFETY: описания и места для ответов — живые локальные значения.
        unsafe {
            self.device.CreateTexture2D(&target, None, Some(&mut drawn))?;
            self.device.CreateTexture2D(&copy, None, Some(&mut copied))?;
            let target = drawn.context("видеокарта не дала памяти")?;
            self.device.CreateRenderTargetView(&target, None, Some(&mut view))?;
            Ok(Plane {
                width,
                height,
                target,
                view: view.context("видеокарта не дала памяти")?,
                copy: copied.context("видеокарта не дала памяти")?,
            })
        }
    }
}

/// Видеокарта, а если её нет — её программная замена, которая есть в каждой Windows.
fn video_card() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut problem = None;
    for kind in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let (mut device, mut context) = (None, None);
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        // SAFETY: места для ответов — живые локальные значения.
        let made = unsafe {
            D3D11CreateDevice(
                None,
                kind,
                HMODULE::default(),
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        match (made, device, context) {
            (Ok(()), Some(device), Some(context)) => return Ok((device, context)),
            (made, ..) => problem = made.err(),
        }
    }
    bail!("видеокарта не отвечает: {problem:?}")
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    const SOURCE: &str = include_str!("planes.hlsl");
    let (mut code, mut errors) = (None, None);
    // SAFETY: исходный текст вшит в программу, а длина взята у него же.
    let made = unsafe {
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(error) = made {
        let about =
            errors.as_ref().map(|errors| String::from_utf8_lossy(bytes(errors)).into_owned());
        bail!("шейдер: {error} {}", about.unwrap_or_default());
    }
    code.context("шейдер не собрался")
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: память принадлежит объекту и живёт столько же.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    use super::*;

    const HD: VideoSize = VideoSize { width: 1280, height: 720, fps: 30 };

    #[test]
    fn frame_fits_keeps_shape_and_never_grows() {
        let size = |w, h| fit(SizeInt32 { Width: w, Height: h }, HD);
        assert_eq!(size(1920, 1080), (1280, 720));
        assert_eq!(size(1080, 1920), (404, 720));
        assert_eq!(size(801, 601), (800, 600));
        assert_eq!(size(0, 0), (2, 2));
        assert_eq!([1.0, 2.0, 4.0].map(spread), [0.0, 0.5, 1.0]);
    }

    /// Слева красное, справа синее, посередине граница: видны и цвета, и порядок плоскостей.
    #[test]
    fn colours_and_places_survive_conversion() {
        let mut painter = Painter::new().unwrap();
        let (width, height) = (640u32, 360u32);
        let pixel =
            |i: u32| if i % width < width / 2 { [0, 0, 255, 255] } else { [255, 0, 0, 255] };
        let pixels: Vec<u8> = (0..width * height).flat_map(pixel).collect();
        let about = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let initial = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        // SAFETY: описание, точки и место для ответа живут дольше вызова.
        unsafe { painter.device.CreateTexture2D(&about, Some(&initial), Some(&mut texture)) }
            .unwrap();
        let size = SizeInt32 { Width: width as i32, Height: height as i32 };
        let small = VideoSize { width: 320, height: 180, fps: 30 };
        let frame = painter.convert(&texture.unwrap(), size, small).unwrap();
        assert_eq!((frame.width, frame.height, frame.data.len()), (320, 180, 320 * 180 * 3 / 2));
        let near = |at: usize, wanted: u8| {
            assert!(
                frame.data[at].abs_diff(wanted) <= 2,
                "{at}: {} вместо {wanted}",
                frame.data[at]
            );
        };
        let (u, v) = (320 * 180, 320 * 180 + 160 * 90);
        for row in [0, 89] {
            near(row * 2 * 320 + 10, 81);
            near(row * 2 * 320 + 310, 41);
            near(u + row * 160 + 5, 90);
            near(u + row * 160 + 155, 240);
            near(v + row * 160 + 5, 240);
            near(v + row * 160 + 155, 110);
        }
    }
}
