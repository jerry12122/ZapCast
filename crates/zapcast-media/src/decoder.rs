//! Video decoder: frames are decoded as soon as they arrive, no reordering buffer.
use crate::VideoFrame;
use ffmpeg_next as ff;
use ff::format::Pixel;
use ff::software::scaling;
use zapcast_core::proto::VideoCodec;

pub struct VideoDecoder {
    dec: ff::decoder::Video,
    scaler: Option<(scaling::Context, u32, u32, Pixel)>,
    frame: ff::frame::Video,
    rgba: ff::frame::Video,
    pub codec: VideoCodec,
}

impl VideoDecoder {
    pub fn new(codec: VideoCodec) -> anyhow::Result<Self> {
        crate::init();
        let id = match codec {
            VideoCodec::Hevc => ff::codec::Id::HEVC,
            VideoCodec::H264 => ff::codec::Id::H264,
        };
        let c = ff::decoder::find(id).ok_or_else(|| anyhow::anyhow!("no decoder for {codec:?}"))?;
        let mut ctx = ff::codec::context::Context::new_with_codec(c);
        unsafe {
            let p = ctx.as_mut_ptr();
            (*p).flags |= ff::ffi::AV_CODEC_FLAG_LOW_DELAY as i32;
            (*p).flags2 |= ff::ffi::AV_CODEC_FLAG2_FAST as i32;
            // Frame threading adds a frame of delay per thread; slice threading doesn't.
            (*p).thread_type = ff::ffi::FF_THREAD_SLICE as i32;
            (*p).thread_count = 0;
        }
        let dec = ctx.decoder().video()?;
        Ok(VideoDecoder { dec, scaler: None, frame: ff::frame::Video::empty(), rgba: ff::frame::Video::empty(), codec })
    }

    /// Decode one access unit; returns RGBA pictures ready to show.
    pub fn decode(&mut self, data: &[u8], pts_us: u64) -> anyhow::Result<Vec<VideoFrame>> {
        let mut pkt = ff::Packet::copy(data);
        pkt.set_pts(Some(pts_us as i64));
        self.dec.send_packet(&pkt)?;
        let mut out = Vec::new();
        while self.dec.receive_frame(&mut self.frame).is_ok() {
            let (w, h, fmt) = (self.frame.width(), self.frame.height(), self.frame.format());
            if self.scaler.as_ref().map(|s| (s.1, s.2, s.3)) != Some((w, h, fmt)) {
                let sc = scaling::Context::get(fmt, w, h, Pixel::RGBA, w, h, scaling::Flags::FAST_BILINEAR)?;
                self.scaler = Some((sc, w, h, fmt));
                self.rgba = ff::frame::Video::new(Pixel::RGBA, w, h);
            }
            self.scaler.as_mut().unwrap().0.run(&self.frame, &mut self.rgba)?;
            let stride = self.rgba.stride(0);
            let row = w as usize * 4;
            let src = self.rgba.data(0);
            let mut data = Vec::with_capacity(row * h as usize);
            for y in 0..h as usize {
                data.extend_from_slice(&src[y * stride..y * stride + row]);
            }
            out.push(VideoFrame { width: w, height: h, stride: row, data, pts_us: self.frame.pts().unwrap_or(pts_us as i64) as u64 });
        }
        Ok(out)
    }
}
