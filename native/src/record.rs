//! 录屏实现：GDI 抓帧 + Media Foundation SinkWriter 编码 H.264 MP4，可选 WASAPI 系统声音 / 麦克风。
//!
//! 设计要点（内存/体积优先）：
//! - 视频与音频写入同一个 MP4：SinkWriter 增加视频流（H.264）与音频流（AAC），单文件直写。
//! - 抓帧在调用线程按 fps 节流；WASAPI 采集在独立线程，通过有上限的环形队列交给调用线程写入，
//!   队列满时丢弃最旧数据，内存不随录制时长增长。
//! - 抓帧得到 top-down BGRA；写入 MF 的 RGB32 缓冲时逐行镜像（MF 未压缩 RGB32 默认 bottom-up）。
//! - 音频统一转换为 48kHz/2ch/16bit PCM：混音后 clamp，再交给 SinkWriter 的 AAC 编码器。
//!
//! 约定：必须在专用后台线程调用（record 内部会 CoInitializeEx(MTA) / MFStartup）。

use std::collections::VecDeque;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::core::{GUID, PCWSTR};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, EDataFlow,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::MediaFoundation::{
    IMFSinkWriter, MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Audio, MFMediaType_Video, MFShutdown,
    MFStartup, MFVideoFormat_H264, MFVideoFormat_RGB32, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_VERSION,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use crate::types::{ImageBuf, Rect};

/// 输出音频统一格式：48kHz / 2ch / 16bit。
const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u32 = 2;
const AUDIO_BLOCK_ALIGN: u32 = CHANNELS * 2;
const AUDIO_BYTES_PER_SEC: u32 = SAMPLE_RATE * AUDIO_BLOCK_ALIGN;
/// AAC 编码码率：192kbps。
const AAC_BYTES_PER_SEC: u32 = 24_000;
/// 每次写入 SinkWriter 的音频块：100ms。
const AUDIO_FRAMES_PER_CHUNK: usize = 4_800;
/// 音频队列上限：3 秒，超出丢弃最旧数据。
const AUDIO_QUEUE_LIMIT: usize = SAMPLE_RATE as usize * CHANNELS as usize * 3;
/// 100ns 时间单位。
const HNS_PER_SEC: i64 = 10_000_000;
/// WAVE_FORMAT_EXTENSIBLE
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// KSDATAFORMAT_SUBTYPE_IEEE_FLOAT（位于 Win32_Media_Multimedia，本工程未启用该 feature，故内联 GUID）。
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

#[derive(Clone, Copy, PartialEq, Eq)]
enum AudioMode {
    None,
    System,
    Microphone,
    Both,
}

impl AudioMode {
    fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "none" => Ok(AudioMode::None),
            "system" => Ok(AudioMode::System),
            "microphone" | "mic" => Ok(AudioMode::Microphone),
            "both" => Ok(AudioMode::Both),
            other => Err(format!(
                "未知音频源：{other}（支持 none / system / microphone / both）"
            )),
        }
    }
}

/// 阻塞式录屏：在后台线程调用。stop 置 true 时停止抓帧/采集并 finalize 输出文件。
pub fn record(
    rect: Rect,
    output: &Path,
    fps: u32,
    audio_source: &str,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    if rect.is_empty() {
        return Err("录制区域为空".into());
    }
    let width = rect.width() as u32 & !1;
    let height = rect.height() as u32 & !1;
    if width < 16 || height < 16 {
        return Err(format!("录制区域过小：{width}×{height}（至少 16×16）"));
    }
    let fps = fps.clamp(1, 60);
    let mode = AudioMode::parse(audio_source)?;
    let capture_rect = Rect::new(rect.left, rect.top, rect.left + width as i32, rect.top + height as i32);

    // 录制线程的 COM / Media Foundation 初始化。
    let com_owned = unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        hr.is_ok()
    };
    if unsafe { MFStartup(MF_VERSION, 0) }.is_err() {
        if com_owned {
            unsafe { CoUninitialize() };
        }
        return Err("MFStartup 失败：无法初始化 Media Foundation".into());
    }

    let result = unsafe {
        run(capture_rect, width, height, fps, mode, output, &stop)
    };

    unsafe {
        let _ = MFShutdown();
    }
    if com_owned {
        unsafe { CoUninitialize() };
    }
    result
}

/// 可用的音频源标识（对应 audio_source 参数的取值）。
/// 只枚举默认端点是否存在；设备友好名需要 Win32_UI_Shell_PropertiesSystem feature，本工程未启用。
pub fn available_audio_sources() -> Vec<String> {
    let mut out = vec!["none".to_string()];
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let com_owned = hr.is_ok();
    unsafe {
        if let Ok(enumerator) = create_enumerator() {
            let render = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).is_ok();
            let capture = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole).is_ok();
            if render {
                out.push("system".into());
            }
            if capture {
                out.push("microphone".into());
            }
            if render && capture {
                out.push("both".into());
            }
        }
    }
    if com_owned {
        unsafe { CoUninitialize() };
    }
    out
}

unsafe fn create_enumerator() -> Result<IMMDeviceEnumerator, String> {
    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        .map_err(|e| format!("创建设备枚举器失败: {e}"))
}

// ---------------------------------------------------------------------------
// 主流程
// ---------------------------------------------------------------------------

unsafe fn run(
    capture_rect: Rect,
    width: u32,
    height: u32,
    fps: u32,
    mode: AudioMode,
    output: &Path,
    stop: &AtomicBool,
) -> Result<(), String> {
    // 1. 启动音频采集线程。音频不可用时降级为纯视频，但把失败原因留给最后返回给调用方，
    //    避免 windows_subsystem 下 eprintln 静默丢失。
    let mut audio = None;
    let mut audio_problem: Option<String> = None;
    if mode != AudioMode::None {
        match AudioSession::start(mode) {
            Ok((session, note)) => {
                if !note.is_empty() {
                    eprintln!("[snapflow-record] 音频降级：{note}");
                    audio_problem = Some(note);
                }
                audio = Some(session);
            }
            Err(e) => {
                eprintln!("[snapflow-record] 音频采集不可用，改为纯视频录制：{e}");
                audio_problem = Some(e);
            }
        }
    }

    // 2. 创建 SinkWriter（带音频失败时回退为纯视频）。
    let build = |with_audio: bool|
     -> Result<(IMFSinkWriter, u32, Option<u32>, Option<String>), String> {
        build_writer(output, width, height, fps, with_audio)
    };
    let (writer, video_stream, audio_stream, audio_error) = match build(audio.is_some()) {
        Ok(value) => value,
        Err(e) if audio.is_some() => {
            eprintln!("[snapflow-record] 音轨创建失败，回退纯视频：{e}");
            audio_problem = Some(e);
            if let Some(mut session) = audio.take() {
                session.shutdown();
            }
            build(false)?
        }
        Err(e) => return Err(e),
    };
    if let Some(error) = audio_error {
        eprintln!("[snapflow-record] 音频轨不可用：{error}");
        audio_problem = Some(error);
    }

    // 3. 丢掉 SinkWriter 初始化期间采集的音频预滚，避免音画起点偏移。
    if let Some(session) = audio.as_ref() {
        session.clear();
    }

    // 4. 抓帧 + 写音频。
    let frame_duration = (HNS_PER_SEC / fps as i64).max(1);
    let frame_interval_ns = 1_000_000_000u64 / fps as u64;
    let started = Instant::now();
    let mut frame_index: u64 = 0;
    let mut frames_written: u64 = 0;
    let mut pending_audio: Vec<i16> = Vec::with_capacity(AUDIO_FRAMES_PER_CHUNK * 2 * 4);
    let mut audio_frames_written: u64 = 0;
    let mut queue_error: Option<String> = None;

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // 帧率节流：睡到下一帧目标时刻（分段 sleep，避免忙等）。但注意 stop 可能在 sleep 期间置位。
        let target = started + Duration::from_nanos(frame_index * frame_interval_ns);
        loop {
            let now = Instant::now();
            if now >= target || stop.load(Ordering::Relaxed) {
                break;
            }
            let remaining = target - now;
            thread::sleep(remaining.min(Duration::from_millis(5)));
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }

        if let Some(image) = crate::win_util::capture_rect(capture_rect) {
            if image.width != width || image.height != height {
                // 理论不会发生；尺寸不符宁可跳过，避免 SinkWriter 收到非法缓冲。
            } else {
                write_video_frame(&writer, video_stream, &image, frame_index, frame_duration)?;
                frames_written += 1;
                frame_index += 1;
            }
        } else {
            // 抓帧失败：跳过该帧（时间戳保持递增），不阻塞录制。
            frame_index += 1;
        }

        if let Some(session) = audio.as_ref() {
            session.drain(&mut pending_audio);
            if let Err(e) = flush_audio(
                &writer,
                audio_stream,
                &mut pending_audio,
                &mut audio_frames_written,
            ) {
                queue_error = Some(e);
            }
        }
        if let Some(err) = queue_error.take() {
            return Err(err);
        }
    }

    // 5. 至少写一帧，保证 MP4 有效。
    if frames_written == 0 {
        if let Some(image) = crate::win_util::capture_rect(capture_rect) {
            if image.width == width && image.height == height {
                write_video_frame(&writer, video_stream, &image, frame_index, frame_duration)?;
                frames_written += 1;
            }
        }
        if frames_written == 0 {
            return Err("抓帧失败：无法从屏幕获取画面".into());
        }
    }

    // 6. 收尾音频：停止采集线程，排空队列，补一段静音避免 AAC 空轨。
    if let Some(mut session) = audio.take() {
        session.shutdown_join();
        session.drain(&mut pending_audio);
        if let Some(stream) = audio_stream {
            flush_audio(&writer, Some(stream), &mut pending_audio, &mut audio_frames_written)?;
            if audio_frames_written == 0 {
                let silence = vec![0i16; AUDIO_FRAMES_PER_CHUNK * CHANNELS as usize];
                write_audio_chunk(&writer, stream, &silence, audio_frames_written)?;
            }
        }
    } else if let Some(stream) = audio_stream {
        // 理论上 audio 与 audio_stream 一致；保险处理。
        if audio_frames_written == 0 {
            let silence = vec![0i16; AUDIO_FRAMES_PER_CHUNK * CHANNELS as usize];
            write_audio_chunk(&writer, stream, &silence, audio_frames_written)?;
        }
        flush_audio(&writer, Some(stream), &mut pending_audio, &mut audio_frames_written)?;
    }

    writer.Finalize().map_err(|e| format!("Finalize 失败: {e}"))?;
    // 视频已经落盘可用；音频失败以 Err 明确上报，让调用方提示用户，而不是静默产出一个无声文件。
    if let Some(problem) = audio_problem {
        return Err(format!(
            "视频已保存到 {}，但音频未录制：{problem}",
            output.display()
        ));
    }
    Ok(())
}

unsafe fn build_writer(
    output: &Path,
    width: u32,
    height: u32,
    fps: u32,
    with_audio: bool,
) -> Result<(IMFSinkWriter, u32, Option<u32>, Option<String>), String> {
    let mut wide: Vec<u16> = output.as_os_str().encode_wide().collect();
    wide.push(0);
    let writer = MFCreateSinkWriterFromURL(PCWSTR(wide.as_ptr()), None, None)
        .map_err(|e| format!("创建 SinkWriter 失败: {e}"))?;

    // 视频输出流：H.264
    let video_out = video_output_type(width, height, fps)?;
    let video_stream = writer
        .AddStream(&video_out)
        .map_err(|e| format!("添加视频流失败: {e}"))?;
    let video_in = video_input_type(width, height, fps)?;
    writer
        .SetInputMediaType(video_stream, &video_in, None)
        .map_err(|e| format!("设置视频输入类型失败: {e}"))?;

    let mut audio_stream = None;
    let mut audio_error = None;
    if with_audio {
        let audio_out = audio_output_type()?;
        match writer.AddStream(&audio_out) {
            Ok(stream) => {
                let audio_in = audio_input_type()?;
                match writer.SetInputMediaType(stream, &audio_in, None) {
                    Ok(()) => audio_stream = Some(stream),
                    Err(e) => audio_error = Some(format!("设置音频输入类型失败: {e}")),
                }
            }
            Err(e) => audio_error = Some(format!("添加音频流失败: {e}")),
        }
    }

    writer
        .BeginWriting()
        .map_err(|e| format!("BeginWriting 失败: {e}"))?;
    Ok((writer, video_stream, audio_stream, audio_error))
}

unsafe fn video_output_type(width: u32, height: u32, fps: u32) -> Result<IMFMediaTypeHolder, String> {
    let media_type = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType 失败: {e}"))?;
    media_type
        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
        .map_err(|e| format!("设置视频主类型失败: {e}"))?;
    media_type
        .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
        .map_err(|e| format!("设置视频子类型失败: {e}"))?;
    // 屏幕内容压缩率较高：约 pixels*fps/40，限制在 1~12 Mbps。
    let bitrate = ((width as u64 * height as u64 * fps as u64) / 40).clamp(1_000_000, 12_000_000) as u32;
    media_type
        .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
        .map_err(|e| format!("设置码率失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_INTERLACE_MODE, 2) // MFVideoInterlace_Progressive
        .map_err(|e| format!("设置扫描模式失败: {e}"))?;
    media_type
        .SetUINT64(&MF_MT_FRAME_SIZE, pack_ratio(width, height))
        .map_err(|e| format!("设置帧尺寸失败: {e}"))?;
    media_type
        .SetUINT64(&MF_MT_FRAME_RATE, pack_ratio(fps, 1))
        .map_err(|e| format!("设置帧率失败: {e}"))?;
    media_type
        .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_ratio(1, 1))
        .map_err(|e| format!("设置像素比失败: {e}"))?;
    Ok(media_type)
}

unsafe fn video_input_type(width: u32, height: u32, fps: u32) -> Result<IMFMediaTypeHolder, String> {
    let media_type = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType 失败: {e}"))?;
    media_type
        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
        .map_err(|e| format!("设置视频主类型失败: {e}"))?;
    media_type
        .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
        .map_err(|e| format!("设置视频子类型失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_INTERLACE_MODE, 2)
        .map_err(|e| format!("设置扫描模式失败: {e}"))?;
    media_type
        .SetUINT64(&MF_MT_FRAME_SIZE, pack_ratio(width, height))
        .map_err(|e| format!("设置帧尺寸失败: {e}"))?;
    media_type
        .SetUINT64(&MF_MT_FRAME_RATE, pack_ratio(fps, 1))
        .map_err(|e| format!("设置帧率失败: {e}"))?;
    media_type
        .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_ratio(1, 1))
        .map_err(|e| format!("设置像素比失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)
        .map_err(|e| format!("设置独立帧标志失败: {e}"))?;
    Ok(media_type)
}

unsafe fn audio_output_type() -> Result<IMFMediaTypeHolder, String> {
    let media_type = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType 失败: {e}"))?;
    media_type
        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
        .map_err(|e| format!("设置音频主类型失败: {e}"))?;
    media_type
        .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
        .map_err(|e| format!("设置音频子类型失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)
        .map_err(|e| format!("设置声道数失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)
        .map_err(|e| format!("设置采样率失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
        .map_err(|e| format!("设置位深失败: {e}"))?;
    // AAC 输出：AVG_BYTES_PER_SECOND 是压缩后码率（192kbps = 24000 B/s），
    // 不能填 PCM 的字节率，否则编码器会以 MF_E_INVALIDMEDIATYPE 拒绝该类型。
    media_type
        .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_BYTES_PER_SEC)
        .map_err(|e| format!("设置音频字节率失败: {e}"))?;
    Ok(media_type)
}

unsafe fn audio_input_type() -> Result<IMFMediaTypeHolder, String> {
    let media_type = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType 失败: {e}"))?;
    media_type
        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
        .map_err(|e| format!("设置音频主类型失败: {e}"))?;
    media_type
        .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
        .map_err(|e| format!("设置音频子类型失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)
        .map_err(|e| format!("设置声道数失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)
        .map_err(|e| format!("设置采样率失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
        .map_err(|e| format!("设置位深失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, AUDIO_BLOCK_ALIGN)
        .map_err(|e| format!("设置音频块对齐失败: {e}"))?;
    media_type
        .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_BYTES_PER_SEC)
        .map_err(|e| format!("设置音频字节率失败: {e}"))?;
    Ok(media_type)
}

/// IMFMediaType 的别名，便于上面几个构造函数里少写泛型/类型路径。
type IMFMediaTypeHolder = windows::Win32::Media::MediaFoundation::IMFMediaType;

fn pack_ratio(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | low as u64
}

unsafe fn write_video_frame(
    writer: &IMFSinkWriter,
    stream: u32,
    image: &ImageBuf,
    frame_index: u64,
    frame_duration: i64,
) -> Result<(), String> {
    let width = image.width;
    let height = image.height;
    let stride = width as usize * 4;
    let total = stride * height as usize;
    if image.pixels.len() < total {
        return Err("抓帧像素数据长度异常".into());
    }

    let buffer = MFCreateMemoryBuffer(total as u32)
        .map_err(|e| format!("MFCreateMemoryBuffer 失败: {e}"))?;
    let mut data: *mut u8 = ptr::null_mut();
    buffer
        .Lock(&mut data, None, None)
        .map_err(|e| format!("锁定视频缓冲失败: {e}"))?;
    if data.is_null() {
        return Err("锁定视频缓冲返回空指针".into());
    }
    // BGRA(top-down) -> RGB32(bottom-up)：逐行镜像复制。
    for y in 0..height as usize {
        let src = image.pixels.as_ptr().add(y * stride);
        let dst = data.add((height as usize - 1 - y) * stride);
        ptr::copy_nonoverlapping(src, dst, stride);
    }
    buffer.Unlock().map_err(|e| format!("解锁视频缓冲失败: {e}"))?;
    buffer
        .SetCurrentLength(total as u32)
        .map_err(|e| format!("设置视频缓冲长度失败: {e}"))?;

    let sample = MFCreateSample().map_err(|e| format!("MFCreateSample 失败: {e}"))?;
    sample
        .AddBuffer(&buffer)
        .map_err(|e| format!("添加视频缓冲失败: {e}"))?;
    sample
        .SetSampleTime((frame_index as i64) * frame_duration)
        .map_err(|e| format!("设置视频时间戳失败: {e}"))?;
    sample
        .SetSampleDuration(frame_duration)
        .map_err(|e| format!("设置视频时长失败: {e}"))?;
    writer
        .WriteSample(stream, &sample)
        .map_err(|e| format!("写入视频帧失败: {e}"))?;
    Ok(())
}

fn flush_audio(
    writer: &IMFSinkWriter,
    stream: Option<u32>,
    pending: &mut Vec<i16>,
    frames_written: &mut u64,
) -> Result<(), String> {
    let Some(stream) = stream else {
        pending.clear();
        return Ok(());
    };
    let chunk = AUDIO_FRAMES_PER_CHUNK * CHANNELS as usize;
    while pending.len() >= chunk {
        unsafe {
            write_audio_chunk(writer, stream, &pending[..chunk], *frames_written)?;
        }
        pending.drain(..chunk);
        *frames_written += AUDIO_FRAMES_PER_CHUNK as u64;
    }
    Ok(())
}

unsafe fn write_audio_chunk(
    writer: &IMFSinkWriter,
    stream: u32,
    samples: &[i16],
    frames_written: u64,
) -> Result<(), String> {
    let byte_len = samples.len() * 2;
    if byte_len == 0 {
        return Ok(());
    }
    let buffer = MFCreateMemoryBuffer(byte_len as u32)
        .map_err(|e| format!("MFCreateMemoryBuffer 失败: {e}"))?;
    let mut data: *mut u8 = ptr::null_mut();
    buffer
        .Lock(&mut data, None, None)
        .map_err(|e| format!("锁定音频缓冲失败: {e}"))?;
    if data.is_null() {
        return Err("锁定音频缓冲返回空指针".into());
    }
    ptr::copy_nonoverlapping(samples.as_ptr() as *const u8, data, byte_len);
    buffer.Unlock().map_err(|e| format!("解锁音频缓冲失败: {e}"))?;
    buffer
        .SetCurrentLength(byte_len as u32)
        .map_err(|e| format!("设置音频缓冲长度失败: {e}"))?;

    let sample = MFCreateSample().map_err(|e| format!("MFCreateSample 失败: {e}"))?;
    sample
        .AddBuffer(&buffer)
        .map_err(|e| format!("添加音频缓冲失败: {e}"))?;
    let frames = (samples.len() / CHANNELS as usize) as i64;
    sample
        .SetSampleTime((frames_written as i64 * HNS_PER_SEC) / SAMPLE_RATE as i64)
        .map_err(|e| format!("设置音频时间戳失败: {e}"))?;
    sample
        .SetSampleDuration((frames * HNS_PER_SEC) / SAMPLE_RATE as i64)
        .map_err(|e| format!("设置音频时长失败: {e}"))?;
    writer
        .WriteSample(stream, &sample)
        .map_err(|e| format!("写入音频采样失败: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// WASAPI 采集
// ---------------------------------------------------------------------------

struct FormatInfo {
    channels: usize,
    rate: u32,
    bits: u32,
    is_float: bool,
}

struct CaptureStream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    info: FormatInfo,
    resampler: Resampler,
}

struct AudioSession {
    queue: Arc<Mutex<VecDeque<i16>>>,
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

impl AudioSession {
    /// 启动采集线程；返回 (会话, 降级提示)。Err 表示完全无法采集音频。
    fn start(mode: AudioMode) -> Result<(Self, String), String> {
        let queue: Arc<Mutex<VecDeque<i16>>> = Arc::new(Mutex::new(VecDeque::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<String, String>>();
        let queue_in = queue.clone();
        let stop_in = stop.clone();

        let join = thread::Builder::new()
            .name("snapflow-audio".into())
            .spawn(move || {
                let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let com_owned = hr.is_ok();
                let mut streams: Vec<CaptureStream> = Vec::new();
                let mut note = String::new();
                let targets: &[(EDataFlow, bool)] = match mode {
                    AudioMode::System => &[(eRender, true)],
                    AudioMode::Microphone => &[(eCapture, false)],
                    AudioMode::Both => &[(eRender, true), (eCapture, false)],
                    AudioMode::None => &[],
                };
                for (flow, loopback) in targets {
                    match unsafe { create_capture_stream(*flow, *loopback) } {
                        Ok(stream) => streams.push(stream),
                        Err(e) => {
                            if note.is_empty() {
                                note = e;
                            } else {
                                note.push_str("；");
                                note.push_str(&e);
                            }
                        }
                    }
                }
                let mut start_error: Option<String> = None;
                for stream in &streams {
                    if let Err(e) = unsafe { stream.client.Start() } {
                        start_error = Some(format!("启动音频采集失败: {e}"));
                        break;
                    }
                }
                if let Some(e) = start_error {
                    for stream in &streams {
                        let _ = unsafe { stream.client.Stop() };
                    }
                    let _ = ready_tx.send(Err(e));
                    if com_owned {
                        unsafe { CoUninitialize() };
                    }
                    return;
                }
                if streams.is_empty() {
                    let _ = ready_tx.send(Err(if note.is_empty() {
                        "没有可用的音频端点".to_string()
                    } else {
                        note
                    }));
                    if com_owned {
                        unsafe { CoUninitialize() };
                    }
                    return;
                }
                let _ = ready_tx.send(Ok(note));

                let mut scratch: Vec<[f32; 2]> = Vec::with_capacity(8_192);
                let mut per_stream: Vec<Vec<i16>> = (0..streams.len()).map(|_| Vec::new()).collect();
                let mut mixed: Vec<i16> = Vec::with_capacity(8_192);
                while !stop_in.load(Ordering::Relaxed) {
                    for (index, stream) in streams.iter_mut().enumerate() {
                        per_stream[index].clear();
                        unsafe {
                            stream.pump(&mut per_stream[index], &mut scratch);
                        }
                    }
                    let frames = per_stream.iter().map(|buffer| buffer.len()).max().unwrap_or(0);
                    if frames > 0 {
                        mixed.clear();
                        mixed.reserve(frames);
                        for frame in 0..frames {
                            let mut acc: i32 = 0;
                            for buffer in &per_stream {
                                if frame < buffer.len() {
                                    acc += buffer[frame] as i32;
                                }
                            }
                            mixed.push(acc.clamp(i16::MIN as i32, i16::MAX as i32) as i16);
                        }
                        if let Ok(mut guard) = queue_in.lock() {
                            guard.extend(mixed.iter().copied());
                            if guard.len() > AUDIO_QUEUE_LIMIT {
                                let overflow = guard.len() - AUDIO_QUEUE_LIMIT;
                                guard.drain(..overflow);
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                // 收尾：把设备里剩余的数据取干净，再停止。
                for (index, stream) in streams.iter_mut().enumerate() {
                    per_stream[index].clear();
                    unsafe {
                        stream.pump(&mut per_stream[index], &mut scratch);
                    }
                }
                if let Ok(mut guard) = queue_in.lock() {
                    for buffer in &per_stream {
                        guard.extend(buffer.iter().copied());
                    }
                    if guard.len() > AUDIO_QUEUE_LIMIT {
                        let overflow = guard.len() - AUDIO_QUEUE_LIMIT;
                        guard.drain(..overflow);
                    }
                }
                for stream in &streams {
                    let _ = unsafe { stream.client.Stop() };
                }
                if com_owned {
                    unsafe { CoUninitialize() };
                }
            })
            .map_err(|e| format!("创建音频线程失败: {e}"))?;

        match ready_rx.recv() {
            Ok(Ok(note)) => Ok((
                AudioSession { queue, stop, join: Some(join) },
                note,
            )),
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(e) => {
                let _ = join.join();
                Err(format!("音频线程无响应: {e}"))
            }
        }
    }

    /// 丢弃已采集但尚未写出的样本（用于丢弃预滚数据）。
    fn clear(&self) {
        if let Ok(mut guard) = self.queue.lock() {
            guard.clear();
        }
    }

    /// 主线程取走已采集的样本（非阻塞）。
    fn drain(&self, pending: &mut Vec<i16>) {
        if let Ok(mut guard) = self.queue.lock() {
            pending.extend(guard.drain(..));
        }
    }

    /// 通知采集线程退出并等待其结束；不丢弃队列中剩余数据。
    fn shutdown_join(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    /// 通知采集线程退出并等待；用于创建 writer 失败后的回退路径。
    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

unsafe fn create_capture_stream(flow: EDataFlow, loopback: bool) -> Result<CaptureStream, String> {
    let enumerator = create_enumerator()?;
    let device = enumerator
        .GetDefaultAudioEndpoint(flow, eConsole)
        .map_err(|e| format!("获取默认音频端点失败: {e}"))?;
    let client: IAudioClient = device
        .Activate(CLSCTX_ALL, None)
        .map_err(|e| format!("激活 IAudioClient 失败: {e}"))?;
    let mix_format = client
        .GetMixFormat()
        .map_err(|e| format!("获取混音格式失败: {e}"))?;
    if mix_format.is_null() {
        return Err("混音格式为空".into());
    }
    let info = read_format_info(mix_format);
    let flags = if loopback { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
    let init = client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        flags,
        2_000_000, // 200ms
        0,
        mix_format,
        None,
    );
    CoTaskMemFree(Some(mix_format as *const c_void));
    init.map_err(|e| format!("初始化音频客户端失败: {e}"))?;
    let capture: IAudioCaptureClient = client
        .GetService()
        .map_err(|e| format!("获取 IAudioCaptureClient 失败: {e}"))?;
    Ok(CaptureStream {
        client,
        capture,
        resampler: Resampler::new(info.rate),
        info,
    })
}

fn read_format_info(format: *const WAVEFORMATEX) -> FormatInfo {
    unsafe {
        let base = &*format;
        let channels = base.nChannels.max(1) as usize;
        let rate = if base.nSamplesPerSec == 0 { SAMPLE_RATE } else { base.nSamplesPerSec };
        let bits = base.wBitsPerSample as u32;
        let mut is_float = base.wFormatTag == 3; // WAVE_FORMAT_IEEE_FLOAT
        if base.wFormatTag == WAVE_FORMAT_EXTENSIBLE && base.cbSize >= 22 {
            let ext = format as *const WAVEFORMATEXTENSIBLE;
            // 结构体为 packed(1)，SubFormat 可能非对齐，必须 read_unaligned。
            let sub = ptr::addr_of!((*ext).SubFormat).read_unaligned();
            is_float = sub == SUBTYPE_IEEE_FLOAT;
        }
        FormatInfo { channels, rate, bits, is_float }
    }
}

impl CaptureStream {
    /// 读取该流所有可用数据，转成 48kHz/2ch/16bit 交错样本追加到 out。
    unsafe fn pump(&mut self, out: &mut Vec<i16>, scratch: &mut Vec<[f32; 2]>) {
        loop {
            let next = match self.capture.GetNextPacketSize() {
                Ok(value) => value,
                Err(_) => return,
            };
            if next == 0 {
                break;
            }
            let mut data: *mut u8 = ptr::null_mut();
            let mut frames: u32 = 0;
            let mut flags: u32 = 0;
            if self
                .capture
                .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                .is_err()
            {
                return;
            }
            if frames == 0 {
                let _ = self.capture.ReleaseBuffer(0);
                continue;
            }
            let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            scratch.clear();
            if silent || data.is_null() {
                scratch.resize(frames as usize, [0.0, 0.0]);
            } else {
                self.decode(data, frames as usize, scratch);
            }
            let _ = self.capture.ReleaseBuffer(frames);
            self.resampler.process(scratch, out);
        }
    }

    unsafe fn decode(&self, data: *const u8, frames: usize, out: &mut Vec<[f32; 2]>) {
        let info = &self.info;
        let channels = info.channels.max(1);
        let bytes_per_sample = (info.bits / 8).max(1) as usize;
        let frame_bytes = bytes_per_sample * channels;
        if frame_bytes == 0 {
            return;
        }
        out.reserve(frames);
        for frame in 0..frames {
            let base = data.add(frame * frame_bytes);
            let left = read_sample(base, info);
            let right = if channels >= 2 {
                read_sample(base.add(bytes_per_sample), info)
            } else {
                left
            };
            out.push([left, right]);
        }
    }
}

unsafe fn read_sample(ptr: *const u8, info: &FormatInfo) -> f32 {
    if info.is_float && info.bits == 32 {
        return (ptr as *const f32).read_unaligned();
    }
    match info.bits {
        16 => (ptr as *const i16).read_unaligned() as f32 / 32_768.0,
        32 => (ptr as *const i32).read_unaligned() as f32 / 2_147_483_648.0,
        24 => {
            let b0 = *ptr as i32;
            let b1 = *ptr.add(1) as i32;
            let b2 = *ptr.add(2) as i32;
            let value = (b0 | (b1 << 8) | (b2 << 16)) << 8 >> 8; // 符号扩展的 24bit
            value as f32 / 8_388_608.0
        }
        8 => (*ptr as f32 - 128.0) / 128.0,
        _ => 0.0,
    }
}

/// 线性插值重采样到 48kHz（跨包保持相位连续）。
struct Resampler {
    step: f64,
    position: f64,
    last: [f32; 2],
}

impl Resampler {
    fn new(source_rate: u32) -> Self {
        let step = if source_rate == 0 { 1.0 } else { source_rate as f64 / SAMPLE_RATE as f64 };
        Self { step, position: 0.0, last: [0.0, 0.0] }
    }

    fn process(&mut self, input: &[[f32; 2]], out: &mut Vec<i16>) {
        let count = input.len();
        if count == 0 {
            return;
        }
        if (self.step - 1.0).abs() < f64::EPSILON {
            for sample in input {
                push_pcm(out, *sample);
            }
            return;
        }
        loop {
            let index = self.position.floor() as isize;
            let fraction = (self.position - index as f64) as f32;
            let next = index + 1;
            if next >= count as isize {
                self.position -= count as f64;
                self.last = input[count - 1];
                break;
            }
            let left = if index < 0 { self.last } else { input[index as usize] };
            let right = input[next as usize];
            let l = left[0] + (right[0] - left[0]) * fraction;
            let r = left[1] + (right[1] - left[1]) * fraction;
            push_pcm(out, [l, r]);
            self.position += self.step;
        }
    }
}

fn push_pcm(out: &mut Vec<i16>, sample: [f32; 2]) {
    out.push((sample[0].clamp(-1.0, 1.0) * 32_767.0) as i16);
    out.push((sample[1].clamp(-1.0, 1.0) * 32_767.0) as i16);
}

// ---------------------------------------------------------------------------
// 测试：cargo test --release record_smoke（需要交互式桌面与音频设备）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn contains(data: &[u8], needle: &[u8]) -> bool {
        data.windows(needle.len()).any(|window| window == needle)
    }

    /// 从 MP4 的 mvhd box 读取时长（秒）。
    fn mp4_duration_seconds(data: &[u8]) -> Option<f64> {
        let position = data.windows(4).position(|window| window == b"mvhd")?;
        let payload = position + 4;
        let version = *data.get(payload)?;
        let (timescale_offset, duration_offset) = if version == 1 {
            (payload + 20, payload + 24)
        } else {
            (payload + 12, payload + 16)
        };
        let read_u32 = |offset: usize| -> Option<u32> {
            let bytes = data.get(offset..offset + 4)?;
            Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        };
        let timescale = read_u32(timescale_offset)? as f64;
        let duration = if version == 1 {
            let bytes = data.get(duration_offset..duration_offset + 8)?;
            let mut value = [0u8; 8];
            value.copy_from_slice(bytes);
            u64::from_be_bytes(value) as f64
        } else {
            read_u32(duration_offset)? as f64
        };
        if timescale <= 0.0 { None } else { Some(duration / timescale) }
    }

    #[test]
    fn available_sources_probe() {
        let sources = available_audio_sources();
        eprintln!("available_audio_sources: {sources:?}");
        assert!(sources.iter().any(|value| value == "none"));
    }

    /// 真实录制 2 秒（视频 + 系统声音）。需要交互式桌面与音频设备，默认忽略：
    ///   cargo test --bin snapflow record_smoke -- --ignored --nocapture
    #[test]
    #[ignore = "需要交互式桌面与音频设备"]
    fn record_smoke() {
        let path = std::env::temp_dir().join("snapflow_record_smoke.mp4");
        let _ = std::fs::remove_file(&path);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_record = stop.clone();
        let path_record = path.clone();
        let handle = std::thread::spawn(move || {
            record(Rect::new(0, 0, 320, 240), &path_record, 30, "system", stop_record)
        });
        thread::sleep(Duration::from_millis(2_000));
        stop.store(true, Ordering::Relaxed);
        let result = handle.join().expect("录制线程 panic");
        let data = std::fs::read(&path).expect("输出文件不存在");
        let duration = mp4_duration_seconds(&data);
        eprintln!(
            "record_smoke: result={:?} size={} duration={:?} ftyp={} avc1={} mp4a={}",
            result,
            data.len(),
            duration,
            contains(&data, b"ftyp"),
            contains(&data, b"avc1"),
            contains(&data, b"mp4a")
        );
        assert!(result.is_ok(), "record 失败: {result:?}");
        assert!(data.len() > 2_000, "输出文件过小: {} 字节", data.len());
        assert!(contains(&data, b"ftyp"), "不是有效 MP4");
        assert!(contains(&data, b"avc1"), "缺少 H.264 视频轨");
        let duration = duration.expect("缺少 mvhd 时长信息");
        assert!(duration > 1.0 && duration < 4.0, "录制时长异常: {duration}s");
        let _ = std::fs::remove_file(&path);
    }
}
