use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

const OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);
const FORMATS: &str = concat!(
    "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,asf,flv,mpeg,mpegts,mpegvideo,",
    "mp3,flac,ogg,wav,aac,aiff,jpeg_pipe,png_pipe,webp_pipe,gif,gif_pipe,bmp_pipe,tiff_pipe,",
    // jpg/jpeg 文件按扩展名被 image2 解复用器认领，jpeg_pipe 只在管道输入时才会被探测。
    "image2"
);

/// 从本地媒体提取首个画面或内嵌封面，输出尺寸受限的 PNG。
pub fn thumbnail(ffmpeg: &Path, path: &Path) -> Option<Vec<u8>> {
    thumbnail_cancellable(ffmpeg, path, || false)
}

/// 本地缩略图生成期间检查取消状态，必要时结束 ffmpeg 子进程。
pub fn thumbnail_cancellable(
    ffmpeg: &Path,
    path: &Path,
    cancelled: impl Fn() -> bool,
) -> Option<Vec<u8>> {
    thumbnail_at_size(ffmpeg, path, 128, cancelled)
}

/// 指定缩略图尺寸档位，保持源图宽高比。
pub fn thumbnail_at_size(
    ffmpeg: &Path,
    path: &Path,
    size: u16,
    cancelled: impl Fn() -> bool,
) -> Option<Vec<u8>> {
    let size = size.clamp(1, 1024);
    let scale = format!("scale={size}:{size}:force_original_aspect_ratio=decrease");
    if cancelled() {
        return None;
    }
    let mut command = Command::new(ffmpeg);
    command
        .args([
            "-nostdin",
            "-v",
            "error",
            "-filter_threads",
            "1",
            "-threads",
            "1",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            FORMATS,
            "-i",
        ])
        .arg(local_input(path)?)
        .args([
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-vf",
            &scale,
            "-threads",
            "1",
            "-c:v",
            "png",
            "-compression_level",
            "1",
            "-f",
            "image2pipe",
            "pipe:1",
        ]);
    read_media_output(command, cancelled)
}

#[derive(Debug)]
pub struct VideoInfo {
    pub duration: Option<Duration>,
    pub dimensions: Option<(u64, u64)>,
    pub frame_rate: Option<f64>,
    pub codec: Option<String>,
    pub audio_codec: Option<String>,
    pub bit_rate: Option<u64>,
}

/// 读取视频流和容器元数据，避免为属性窗口解码画面。
pub fn video_info(path: &Path) -> Option<VideoInfo> {
    let ffprobe = crate::opener::resolve_executable("ffprobe")?;
    let mut command = Command::new(ffprobe);
    command
        .args([
            "-v", "error", "-protocol_whitelist", "file", "-format_whitelist", FORMATS,
            "-show_entries",
            "format=duration,bit_rate:stream=codec_type,codec_name,width,height,avg_frame_rate,duration:stream_disposition=attached_pic",
            "-of", "json", "-i",
        ])
        .arg(local_input(path)?);
    parse_video_info(&read_media_output(command, || false)?)
}

fn parse_video_info(bytes: &[u8]) -> Option<VideoInfo> {
    let data: Value = serde_json::from_slice(bytes).ok()?;
    let streams = data["streams"].as_array()?;
    let video = streams.iter().find(|stream| {
        stream["codec_type"].as_str() == Some("video")
            && stream["disposition"]["attached_pic"].as_u64() != Some(1)
    })?;
    let audio = streams
        .iter()
        .find(|stream| stream["codec_type"].as_str() == Some("audio"));
    let format = &data["format"];
    let duration = |value: &Value| {
        let seconds = value.as_str()?.parse::<f64>().ok()?;
        Duration::try_from_secs_f64(seconds)
            .ok()
            .filter(|duration| !duration.is_zero())
    };
    let frame_rate = video["avg_frame_rate"].as_str().and_then(|rate| {
        let (numerator, denominator) = rate.split_once('/')?;
        let fps = numerator.parse::<f64>().ok()? / denominator.parse::<f64>().ok()?;
        (fps.is_finite() && fps > 0.).then_some(fps)
    });
    Some(VideoInfo {
        duration: duration(&format["duration"]).or_else(|| duration(&video["duration"])),
        dimensions: video["width"]
            .as_u64()
            .zip(video["height"].as_u64())
            .filter(|&(width, height)| width > 0 && height > 0),
        frame_rate,
        codec: video["codec_name"].as_str().map(str::to_owned),
        audio_codec: audio
            .and_then(|stream| stream["codec_name"].as_str())
            .map(str::to_owned),
        bit_rate: format["bit_rate"]
            .as_str()
            .and_then(|rate| rate.parse().ok())
            .filter(|&rate| rate > 0),
    })
}

fn local_input(path: &Path) -> Option<OsString> {
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    // 使用显式文件协议，避免把文件名解析成 URL。
    let mut input = OsString::from("file:");
    input.push(path);
    Some(input)
}

fn read_media_output(mut command: Command, cancelled: impl Fn() -> bool) -> Option<Vec<u8>> {
    if cancelled() {
        return None;
    }
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take().expect("已设置媒体输出管道");
    thread::scope(|scope| {
        // 同时读取输出，避免子进程被已满的管道阻塞。
        let output = thread::Builder::new().spawn_scoped(scope, move || {
            let mut bytes = Vec::new();
            stdout.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes).ok()?;
            (!bytes.is_empty() && bytes.len() as u64 <= OUTPUT_LIMIT).then_some(bytes)
        });
        if let Ok(output) = output {
            let success = wait_for_media(&mut child, cancelled);
            return output.join().ok().flatten().filter(|_| success);
        }
        let _ = child.kill();
        let _ = child.wait();
        None
    })
}

fn wait_for_media(child: &mut Child, cancelled: impl Fn() -> bool) -> bool {
    #[cfg(target_os = "linux")]
    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        process::{Pid, PidfdFlags, pidfd_open},
    };

    // 子进程退出时立即唤醒，同时定期检查取消请求。旧内核沿用轮询。
    #[cfg(target_os = "linux")]
    let mut pidfd = pidfd_open(Pid::from_child(child), PidfdFlags::empty()).ok();
    let interval = Duration::from_millis(15);
    #[cfg(target_os = "linux")]
    let timeout = Timespec::try_from(interval).expect("轮询间隔可表示为系统时间");
    let deadline = Instant::now() + TIMEOUT;
    while !cancelled() && Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                #[cfg(target_os = "linux")]
                if let Some(fd) = &pidfd {
                    let mut fds = [PollFd::new(fd, PollFlags::IN)];
                    if poll(&mut fds, Some(&timeout)).is_ok() {
                        continue;
                    }
                    pidfd = None;
                }
                thread::sleep(interval);
            }
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn cancelled_media_process_exits_without_waiting_for_timeout() {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

        let mut command = Command::new("sleep");
        command.arg("10");
        let polls = AtomicUsize::new(0);
        let started = Instant::now();
        assert!(read_media_output(command, || polls.fetch_add(1, Relaxed) >= 2).is_none());
        assert!(polls.load(Relaxed) >= 3);
        assert!(started.elapsed() < TIMEOUT);
    }

    #[test]
    fn reads_video_metadata_and_skips_attached_cover_art() {
        let info = parse_video_info(
            br#"{
            "streams": [
                {"codec_type":"video","codec_name":"mjpeg","width":300,"height":300,
                 "disposition":{"attached_pic":1}},
                {"codec_type":"video","codec_name":"h264","width":1920,"height":1080,
                 "avg_frame_rate":"30000/1001","duration":"4.250000"},
                {"codec_type":"audio","codec_name":"aac"}
            ],
            "format":{"duration":"N/A","bit_rate":"4200000"}
        }"#,
        )
        .unwrap();
        assert_eq!(info.duration, Some(Duration::from_millis(4250)));
        assert_eq!(info.dimensions, Some((1920, 1080)));
        assert!((info.frame_rate.unwrap() - 29.97).abs() < 0.001);
        assert_eq!(info.codec.as_deref(), Some("h264"));
        assert_eq!(info.audio_codec.as_deref(), Some("aac"));
        assert_eq!(info.bit_rate, Some(4_200_000));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn probes_a_generated_mp4() -> std::io::Result<()> {
        let Some(ffmpeg) = crate::opener::resolve_executable("ffmpeg") else {
            return Ok(());
        };
        if crate::opener::resolve_executable("ffprobe").is_none() {
            return Ok(());
        }
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().join("视频 样本.mp4");
        let status = Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=s=64x48:r=25",
                "-t",
                "1.2",
                "-c:v",
                "mpeg4",
            ])
            .arg(&path)
            .status()?;
        assert!(status.success());
        let info = video_info(&path).expect("样本视频应能读取元数据");
        assert_eq!(info.duration, Some(Duration::from_millis(1200)));
        assert_eq!(info.dimensions, Some((64, 48)));
        assert_eq!(info.codec.as_deref(), Some("mpeg4"));
        Ok(())
    }
}
