//! Opening media files and reading their packets.

use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::path::Path;
use std::ptr;

use crate::error::{MediaError, check};
use crate::frame::ColorInfo;
use crate::sys;

/// How far before a time its key frame is looked for in a file that has no list of them: from
/// each of these on, until one is found. Key frames are seldom more than 10 s apart.
const KEY_FRAME_BACK_US: [i64; 7] = [
    0, 1_000_000, 2_000_000, 4_000_000, 8_000_000, 16_000_000, 32_000_000,
];

/// How far back in the file, in bytes, a seek starts to read where FFmpeg's search for a time
/// fails ([`Demuxer::read_from_before`]): from each of these on, until something is due. No
/// further, as what is read from a key frame on is kept in memory.
const BACK_BYTES: [i64; 5] = [4 << 20, 16 << 20, 64 << 20, 256 << 20, 1 << 30];

/// A file whose times start this late may count its length from 0 ([`Demuxer::length_us`]).
const LATE_US: i64 = 100_000;

/// How long after the end of what its stream gave before a packet can show and be taken as it is.
/// One further on comes after a pause, or its time is wrong ([`Demuxer::late_with`]). What is late
/// by less stays so: the times go back after it by no more than those of good files can.
const STEP_US: i64 = 200_000;

/// How far the times have to go back to tell that they were wrong. FFmpeg works out those of some
/// files and puts them right on the way: the sound of an NSV by up to 76 ms.
const BACK_US: i64 = STEP_US / 2;

/// After a late stretch the times go back by at most this many times the gap before it. Where the
/// stretch begins between two B-frames, that gap is shorter than the stretch is late, and where it
/// ends between two they go back further: each by the time from one P-frame to the next at most. So
/// a stretch that is late by twice that time is told.
const BACK_GAPS: i64 = 3;

/// How much of the stream is read ahead to tell, from the packet on. What is late as a whole is a
/// cluster of Matroska, and those are of 5 s at most where FFmpeg or mkvmerge writes them...
const TELL_US: i64 = 10_000_000;

/// ...and how much of the file: 5 s of what a phone records in 4K (50 Mbit/s), and six times the
/// 5 MB after which FFmpeg closes a cluster. At a real pause each reader has as much in memory.
const TELL_BYTES: usize = 32 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
    Other,
}

/// What a stream holds, as probed.
#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub index: usize,
    pub kind: StreamKind,
    pub codec: String,
    pub profile: i32,
    pub width: i32,
    pub height: i32,
    /// Clockwise rotation to show the picture upright (0, 90, 180, 270).
    pub rotation: i32,
    /// When it starts, from the file's start: a picture can start after its sound. 0 when the
    /// file doesn't say.
    pub start_us: i64,
    /// Its own length, from its start; 0 when the file doesn't say.
    pub duration_us: i64,
    pub time_base: (i32, i32),
    /// Average frame rate as a fraction; (0, 1) when unknown.
    pub frame_rate: (i32, i32),
    pub pixel_format: String,
    pub bit_depth: i32,
    pub color: ColorInfo,
    pub sample_rate: i32,
    pub channels: i32,
    /// An attached picture (cover art), not a video.
    pub attached_picture: bool,
}

/// A picture made of tiles, each a stream of its own: a HEIF grid image, as phones save their
/// photos. The tiles are placed on a canvas, and the picture is cut from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileGrid {
    /// The canvas the tiles are placed on.
    pub canvas_width: i32,
    pub canvas_height: i32,
    /// The picture: where it is cut from the canvas and its size, before its rotation.
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// Each tile: its stream and where its top-left pixel goes on the canvas.
    pub tiles: Vec<GridTile>,
    /// The canvas where no tile covers it, RGBA.
    pub background: [u8; 4],
    /// Clockwise rotation to show the picture upright (0, 90, 180, 270).
    pub rotation: i32,
    /// The ICC profile the grid itself has, if it has one; its tiles can have one instead.
    pub profile: Option<Vec<u8>>,
}

/// One tile of a [`TileGrid`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridTile {
    pub stream: usize,
    pub x: i32,
    pub y: i32,
}

/// A packet read from a file.
pub struct Packet {
    pub(crate) ptr: *mut sys::AVPacket,
    /// Whether its time was found wrong ([`Demuxer::late_with`]). It is one after the file's end
    /// now, which the decoders don't believe.
    late: bool,
}

unsafe impl Send for Packet {}

impl Packet {
    /// The packet at `ptr`, which it owns from here on.
    pub(crate) fn new(ptr: *mut sys::AVPacket) -> Self {
        Self { ptr, late: false }
    }

    pub fn stream_index(&self) -> usize {
        // SAFETY: ptr is a valid packet for the packet's life.
        unsafe { (*self.ptr).stream_index as usize }
    }

    /// Whether the demuxer says that a part of the packet is missing or wrong, or in a transport
    /// stream of the one after it: FFmpeg hands a picture on when the next one begins, with what
    /// it knows of that one (`parse_packet` in its `libavformat/demux.c`). So nothing says it of the
    /// first picture after opening or a seek.
    pub(crate) fn is_corrupt(&self) -> bool {
        // SAFETY: ptr is a valid packet for the packet's life.
        unsafe { (*self.ptr).flags & sys::AV_PKT_FLAG_CORRUPT as i32 != 0 }
    }

    /// How many bytes it has.
    pub(crate) fn size(&self) -> usize {
        // SAFETY: as above.
        unsafe { (*self.ptr).size as usize }
    }

    pub fn is_key(&self) -> bool {
        unsafe { (*self.ptr).flags & sys::AV_PKT_FLAG_KEY as i32 != 0 }
    }

    /// Whether what comes of the packet is not to be shown, as of those before the start of an
    /// MP4's edit list: FFmpeg decodes it and drops the picture.
    pub(crate) fn is_discarded(&self) -> bool {
        unsafe { (*self.ptr).flags & sys::AV_PKT_FLAG_DISCARD as i32 != 0 }
    }

    /// The presentation time, in the stream's time base (`AV_NOPTS_VALUE` when not known).
    pub(crate) fn pts(&self) -> i64 {
        unsafe { (*self.ptr).pts }
    }

    /// Another packet on the same data, which is shared, not copied.
    pub(crate) fn share(&self) -> Result<Packet, MediaError> {
        // SAFETY: ptr is a valid packet; the clone refers to its data or copies it.
        let ptr = unsafe { sys::av_packet_clone(self.ptr) };
        if ptr.is_null() {
            return Err(MediaError::Unsupported("out of memory".into()));
        }
        Ok(Packet {
            ptr,
            late: self.late,
        })
    }

    /// Puts it `by` later (the stream's time base), as one whose time is wrong.
    fn put_off(&mut self, by: i64) {
        self.late = true;
        // SAFETY: ptr is a valid packet, and only this one refers to its times.
        unsafe {
            for time in [&mut (*self.ptr).pts, &mut (*self.ptr).dts] {
                if *time != sys::AV_NOPTS_VALUE {
                    *time = time.saturating_add(by);
                }
            }
        }
    }
}

impl Drop for Packet {
    fn drop(&mut self) {
        unsafe { sys::av_packet_free(&mut self.ptr) };
    }
}

/// An open media file.
pub struct Demuxer {
    pub(crate) ctx: *mut sys::AVFormatContext,
    /// What the file's own times say at its beginning, taken off each packet's times as it is
    /// read and put back on for a seek, so that every file starts at 0. An MP3 counts from before
    /// the encoder's padding, which is never heard (#305), and a transport stream from anywhere,
    /// below 0 too when its clock starts anew on the way (#306). It is the file's start, not each
    /// stream's: a sound that starts after its picture still does.
    origin_us: i64,
    /// The packets read before they were asked for, given before the file's next ones: by a seek
    /// on its way to the time ([`Self::seek`]), and to tell whether a time is wrong
    /// ([`Self::late_with`]). The end of the file or an error, met on the way, keeps its place.
    ahead: VecDeque<Result<Option<Packet>, MediaError>>,
    /// When the file says that it ends; 0 when it doesn't.
    end_us: i64,
    /// The time of the last seek...
    sought_us: i64,
    /// ...and when what each stream gave since then ends, but for late stretches.
    given_us: HashMap<usize, i64>,
}

unsafe impl Send for Demuxer {}

impl Demuxer {
    pub fn open(path: &Path) -> Result<Self, MediaError> {
        let c_path = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| MediaError::Unsupported("a path with a NUL byte".into()))?;
        let mut ctx = ptr::null_mut();
        // SAFETY: FFmpeg allocates the context; on failure it frees it and leaves it null.
        check("open", unsafe {
            sys::avformat_open_input(&mut ctx, c_path.as_ptr(), ptr::null(), ptr::null_mut())
        })?;
        let mut demuxer = Self {
            ctx,
            origin_us: 0,
            ahead: VecDeque::new(),
            end_us: 0,
            sought_us: 0,
            given_us: HashMap::new(),
        };
        check("find stream info", unsafe {
            sys::avformat_find_stream_info(ctx, ptr::null_mut())
        })?;
        // SAFETY: the context is open.
        let start_us = unsafe { (*ctx).start_time };
        if start_us != sys::AV_NOPTS_VALUE {
            demuxer.origin_us = start_us;
        }
        demuxer.end_us = demuxer.duration_us();
        Ok(demuxer)
    }

    /// The container's duration, or the longest stream's.
    pub fn duration_us(&self) -> i64 {
        let d = unsafe { (*self.ctx).duration };
        if d > 0 && d != sys::AV_NOPTS_VALUE {
            return d;
        }
        self.streams()
            .iter()
            .map(|s| s.duration_us)
            .max()
            .unwrap_or(0)
    }

    /// How long the file plays. Matroska, WebM, Opus and WMA files say when they end, not how long
    /// they are, so in a file whose times start late the last packets tell (#306). A file that says
    /// neither, as a browser's recording made in slices or a FLAC written to a pipe, is read to its
    /// end: its packets tell, and it is 0 when they don't either (#448). It reads them: seek before
    /// you read on.
    pub fn length_us(&mut self) -> i64 {
        let said = self.duration_us();
        if said == 0 {
            return self.read_end_us();
        }
        // SAFETY: the context is open.
        let measured = unsafe { (*self.ctx).duration_estimation_method }
            == sys::AVDurationEstimationMethod::AVFMT_DURATION_FROM_PTS;
        if self.origin_us < LATE_US || measured {
            return said;
        }
        // By the picture where there is one: files list its key frames, but seldom the sound's
        // packets, and all of a Matroska file would be read to find the last ones.
        let picture = self
            .best_stream(StreamKind::Video)
            .filter(|&i| !self.stream_info(i).attached_picture);
        let Some(stream) = picture.or_else(|| self.best_stream(StreamKind::Audio)) else {
            return said;
        };
        let mut end_us = 0;
        if self.seek(stream, said).is_ok() {
            end_us = self.read_end_us();
        }
        if end_us > 0 { end_us } else { said }
    }

    /// Reads on to the end of the file, or to an error: the latest end of the packets read, 0 when
    /// none says when it shows.
    fn read_end_us(&mut self) -> i64 {
        let mut end_us = 0;
        while let Ok(Some(packet)) = self.read() {
            // Its stream goes on after one that is late.
            if !packet.late {
                end_us = end_us.max(self.span_us(&packet).map_or(0, |(_, until_us)| until_us));
            }
        }
        end_us
    }

    pub fn stream_count(&self) -> usize {
        unsafe { (*self.ctx).nb_streams as usize }
    }

    pub(crate) fn stream(&self, index: usize) -> *mut sys::AVStream {
        assert!(index < self.stream_count());
        unsafe { *(*self.ctx).streams.add(index) }
    }

    pub fn streams(&self) -> Vec<StreamInfo> {
        (0..self.stream_count())
            .map(|i| self.stream_info(i))
            .collect()
    }

    pub fn stream_info(&self, index: usize) -> StreamInfo {
        // SAFETY: the stream and its parameters live as long as the demuxer.
        unsafe {
            let stream = self.stream(index);
            let par = (*stream).codecpar;
            let kind = match (*par).codec_type {
                sys::AVMediaType::AVMEDIA_TYPE_VIDEO => StreamKind::Video,
                sys::AVMediaType::AVMEDIA_TYPE_AUDIO => StreamKind::Audio,
                sys::AVMediaType::AVMEDIA_TYPE_SUBTITLE => StreamKind::Subtitle,
                _ => StreamKind::Other,
            };
            let codec = cstr(sys::avcodec_get_name((*par).codec_id));
            // The container's crop of the coded pictures (an MP4 `clap` box): top, bottom,
            // left, right.
            let crop = {
                let sd = sys::av_packet_side_data_get(
                    (*par).coded_side_data,
                    (*par).nb_coded_side_data,
                    sys::AVPacketSideDataType::AV_PKT_DATA_FRAME_CROPPING,
                );
                if sd.is_null() || (*sd).size < 16 {
                    [0i32; 4]
                } else {
                    let data = std::slice::from_raw_parts((*sd).data, 16);
                    let at = |i: usize| {
                        i32::try_from(u32::from_le_bytes(
                            data[i * 4..i * 4 + 4].try_into().unwrap(),
                        ))
                        .unwrap_or(0)
                    };
                    [at(0), at(1), at(2), at(3)]
                }
            };
            let tb = (*stream).time_base;
            let start_us = if (*stream).start_time != sys::AV_NOPTS_VALUE {
                sys::av_rescale_q((*stream).start_time, tb, sys::AV_TIME_BASE_Q) - self.origin_us
            } else {
                0
            };
            let duration_us = if (*stream).duration > 0 && (*stream).duration != sys::AV_NOPTS_VALUE
            {
                sys::av_rescale_q((*stream).duration, tb, sys::AV_TIME_BASE_Q)
            } else {
                0
            };
            let fr = (*stream).avg_frame_rate;
            let format = sys::AVPixelFormat((*par).format);
            let (pixel_format, bit_depth) = if kind == StreamKind::Video {
                let desc = sys::av_pix_fmt_desc_get(format);
                if desc.is_null() {
                    (String::new(), 8)
                } else {
                    (cstr((*desc).name), (*desc).comp[0].depth)
                }
            } else {
                (String::new(), 0)
            };
            let side = sys::av_packet_side_data_get(
                (*par).coded_side_data,
                (*par).nb_coded_side_data,
                sys::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
            );
            let rotation = rotation_of(side);
            StreamInfo {
                index,
                kind,
                codec,
                profile: (*par).profile,
                width: (*par).width - crop[2] - crop[3],
                height: (*par).height - crop[0] - crop[1],
                rotation,
                start_us,
                duration_us,
                time_base: (tb.num, tb.den),
                frame_rate: (fr.num, fr.den.max(1)),
                pixel_format,
                bit_depth,
                color: ColorInfo {
                    matrix: sys::enum_value((*par).color_space.0),
                    range: sys::enum_value((*par).color_range.0),
                    transfer: sys::enum_value((*par).color_trc.0),
                    primaries: sys::enum_value((*par).color_primaries.0),
                },
                sample_rate: (*par).sample_rate,
                channels: (*par).ch_layout.nb_channels,
                attached_picture: (*stream).disposition & sys::AV_DISPOSITION_ATTACHED_PIC as i32
                    != 0,
            }
        }
    }

    /// The container format's short names ("mov,mp4,m4a,3gp,3g2,mj2", "image2", "png_pipe").
    pub fn format_name(&self) -> String {
        unsafe { cstr((*(*self.ctx).iformat).name) }
    }

    /// A container metadata value, such as "creation_time".
    pub fn metadata(&self, key: &str) -> Option<String> {
        let key = std::ffi::CString::new(key).ok()?;
        // SAFETY: the dictionary lives as long as the demuxer; the entry is read at once.
        unsafe {
            let entry = sys::av_dict_get((*self.ctx).metadata, key.as_ptr(), ptr::null(), 0);
            (!entry.is_null()).then(|| cstr((*entry).value))
        }
    }

    /// The main stream of `kind`, as FFmpeg picks it: a sound among those it has a decoder for, if
    /// there are any. Some iPhone videos have a spatial sound that it can't decode (`apac`) before
    /// the stereo one, marked as the default (#435).
    pub fn best_stream(&self, kind: StreamKind) -> Option<usize> {
        let media = match kind {
            StreamKind::Video => sys::AVMediaType::AVMEDIA_TYPE_VIDEO,
            StreamKind::Audio => sys::AVMediaType::AVMEDIA_TYPE_AUDIO,
            StreamKind::Subtitle => sys::AVMediaType::AVMEDIA_TYPE_SUBTITLE,
            StreamKind::Other => return None,
        };
        // Not for a picture: a video without a decoder would give way to its cover.
        if kind == StreamKind::Audio {
            // FFmpeg passes over streams without a decoder when it can say which one it found.
            let mut decoder = ptr::null();
            // SAFETY: the context is open, and `decoder` outlives the call.
            let i = unsafe { sys::av_find_best_stream(self.ctx, media, -1, -1, &mut decoder, 0) };
            if i >= 0 {
                return Some(i as usize);
            }
        }
        let i = unsafe { sys::av_find_best_stream(self.ctx, media, -1, -1, ptr::null_mut(), 0) };
        (i >= 0).then_some(i as usize)
    }

    /// An error that names the stream's codec when FFmpeg has no decoder for it: nothing of the
    /// stream is ever shown or heard then (#435).
    pub fn check_decoder(&self, stream: usize) -> Result<(), MediaError> {
        self.decoder(stream).map(|_| ())
    }

    /// FFmpeg's default decoder for `stream`.
    pub(crate) fn decoder(&self, stream: usize) -> Result<*const sys::AVCodec, MediaError> {
        // SAFETY: the stream and its parameters live as long as the demuxer.
        let (id, tag) = unsafe {
            let par = (*self.stream(stream)).codecpar;
            ((*par).codec_id, (*par).codec_tag)
        };
        // SAFETY: only looks the codec up in FFmpeg's list.
        let decoder = unsafe { sys::avcodec_find_decoder(id) };
        if !decoder.is_null() {
            return Ok(decoder);
        }
        // A codec that FFmpeg doesn't know has the file's own four letters, if any.
        let codec = match (id, tag) {
            (sys::AVCodecID::AV_CODEC_ID_NONE, 0) => "an unknown codec".into(),
            (sys::AVCodecID::AV_CODEC_ID_NONE, tag) => tag.to_le_bytes().escape_ascii().to_string(),
            // SAFETY: the name is a string of FFmpeg's own.
            _ => cstr(unsafe { sys::avcodec_get_name(id) }),
        };
        Err(MediaError::Unsupported(format!("no decoder for {codec}")))
    }

    /// The tile grid that is the file's main picture (a HEIF grid image whose item is the
    /// primary one), if there is one. Its tiles are streams too, and [`Self::best_stream`] may
    /// pick one of them, or the thumbnail, as if it were the picture.
    pub fn tile_grid(&self) -> Option<TileGrid> {
        // SAFETY: the groups, their streams and parameters live as long as the demuxer. Only
        // fields FFmpeg 9.0 has are read (CI's Linux build links 9.0): the group's `streams` and
        // the tile grid's own side data, which 9.1 still fills beside its newer `entries` and
        // the group's side data.
        unsafe {
            let ctx = self.ctx;
            for g in 0..(*ctx).nb_stream_groups as usize {
                let group = *(*ctx).stream_groups.add(g);
                if (*group).type_ != sys::AVStreamGroupParamsType::AV_STREAM_GROUP_PARAMS_TILE_GRID
                    || (*group).disposition & sys::AV_DISPOSITION_DEFAULT as i32 == 0
                {
                    continue;
                }
                let grid = (*group).params.tile_grid;
                if grid.is_null() {
                    continue;
                }
                let mut tiles = Vec::with_capacity((*grid).nb_tiles as usize);
                for k in 0..(*grid).nb_tiles as usize {
                    let offset = &*(*grid).offsets.add(k);
                    if offset.idx >= (*group).nb_streams {
                        return None;
                    }
                    let stream = *(*group).streams.add(offset.idx as usize);
                    tiles.push(GridTile {
                        stream: (*stream).index as usize,
                        x: offset.horizontal,
                        y: offset.vertical,
                    });
                }
                let side = sys::av_packet_side_data_get(
                    (*grid).coded_side_data,
                    (*grid).nb_coded_side_data,
                    sys::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
                );
                let icc = sys::av_packet_side_data_get(
                    (*grid).coded_side_data,
                    (*grid).nb_coded_side_data,
                    sys::AVPacketSideDataType::AV_PKT_DATA_ICC_PROFILE,
                );
                let profile = (!icc.is_null() && !(*icc).data.is_null())
                    .then(|| std::slice::from_raw_parts((*icc).data, (*icc).size).to_vec());
                return Some(TileGrid {
                    canvas_width: (*grid).coded_width,
                    canvas_height: (*grid).coded_height,
                    left: (*grid).horizontal_offset,
                    top: (*grid).vertical_offset,
                    width: (*grid).width,
                    height: (*grid).height,
                    tiles,
                    background: (*grid).background,
                    rotation: rotation_of(side),
                    profile,
                });
            }
            None
        }
    }

    /// The next packet, or `None` at the end of the file. Its times count from the file's start.
    /// Where they are wrong and nothing but the packets after it tells, they are put after the
    /// file's end (#376).
    pub fn read(&mut self) -> Result<Option<Packet>, MediaError> {
        let next = match self.ahead.pop_front() {
            Some(next) => next,
            None => self.read_file(),
        };
        let Some(mut packet) = next? else {
            return Ok(None);
        };
        if !packet.late {
            self.judge(&mut packet);
        }
        Ok(Some(packet))
    }

    /// Puts `packet`, about to be given, after the file's end when its time is wrong, with those
    /// read ahead that are late with it: the decoders then have them follow what came before
    /// (#333, #355), as they do for a time that is after the end by itself. In a file that says no
    /// length, or once it holds more than it says, they take every time, so none is changed.
    fn judge(&mut self, packet: &mut Packet) {
        let stream = packet.stream_index();
        // SAFETY: the stream and its parameters live as long as the demuxer.
        let kind = unsafe { (*(*self.stream(stream)).codecpar).codec_type };
        // Nothing reads the other streams, and subtitles have pauses everywhere.
        if kind != sys::AVMediaType::AVMEDIA_TYPE_VIDEO
            && kind != sys::AVMediaType::AVMEDIA_TYPE_AUDIO
        {
            return;
        }
        let Some((shows_us, until_us)) = self.span_us(packet) else {
            return;
        };
        let given_us = self.given_us.get(&stream).copied();
        // The first packet after a seek is one from before the time, how far isn't known.
        let before_us = given_us.unwrap_or(self.sought_us);
        let late = if shows_us > before_us.saturating_add(STEP_US) && before_us.max(0) < self.end_us
        {
            self.late_with(packet, given_us)
        } else {
            None
        };
        let Some((count, stretch_us)) = late else {
            let given_us = given_us.map_or(until_us, |given_us| given_us.max(until_us));
            self.given_us.insert(stream, given_us);
            return;
        };
        // Every late stretch begins at the same time, so a decoder that held the last one's
        // against this one would have it earlier than what came before, and doesn't.
        let begins = self.in_stream(stream, self.end_us.saturating_mul(2));
        let by = begins.saturating_sub(packet.pts());
        // One late picture alone is only told by a few after it, which are in place: before the gap.
        let least = self.in_stream(stream, stretch_us - STEP_US / 2);
        packet.put_off(by);
        let ahead = self.ahead.iter_mut().flatten().flatten();
        let ours = ahead.filter(|next| next.stream_index() == stream);
        for next in ours.take(count).filter(|next| next.pts() >= least) {
            next.put_off(by);
        }
    }

    /// `packet` shows well after `given_us`, the end of what its stream gave before it (`None`:
    /// nothing since the last seek). That is a pause, or its time is wrong, and that of the packets
    /// after it too when a cluster of Matroska has the wrong one. Reads on to tell: after a wrong
    /// stretch the times go back, by about as much as they jumped ahead. Gives how many of the
    /// stream's packets were read up to there, and when the stretch begins by its wrong times: those
    /// that show from then on are late. `None` when nothing tells that this one's time is wrong.
    ///
    /// In a good file the times at which pictures show go back too (B-frames), but not those at
    /// which they are decoded. Matroska doesn't say the latter: FFmpeg works them out, and after a
    /// late stretch it gives the former. So a picture also has to show before more of those decoded
    /// before it than one of the stream ever does.
    fn late_with(&mut self, packet: &Packet, given_us: Option<i64>) -> Option<(usize, i64)> {
        let stream = packet.stream_index();
        let given_us = given_us.unwrap_or(i64::MIN);
        let (from_us, until_us) = self.span_us(packet)?;
        let mut decoded_us = self.decoded_us(packet);
        // SAFETY: the stream and its parameters live as long as the demuxer.
        let reordered = unsafe { (*(*self.stream(stream)).codecpar).video_delay }.max(0) as usize;
        // When the packets from this one on show and until when, in the order in which they show.
        let mut shown = vec![(from_us, until_us)];
        // The first to show of those after the stretch, once the times went back.
        let mut back_to_us = None;
        let (mut count, mut bytes) = (0, 0);
        for i in 0.. {
            if i == self.ahead.len() {
                if bytes >= TELL_BYTES {
                    break;
                }
                let next = self.read_file();
                self.ahead.push_back(next);
            }
            let Ok(Some(next)) = &self.ahead[i] else {
                break;
            };
            // SAFETY: ptr is a valid packet for the packet's life.
            bytes += unsafe { (*next.ptr).size } as usize;
            if next.stream_index() != stream {
                continue;
            }
            let was_decoded_us = decoded_us;
            decoded_us = self.decoded_us(next).or(was_decoded_us);
            if let Some((shows_us, ends_us)) = self.span_us(next) {
                if back_to_us.is_some_and(|us| us <= shows_us) {
                    break;
                }
                let place = shown.partition_point(|&(us, _)| us <= shows_us);
                let back_us = shown[shown.len() - 1].0.saturating_sub(shows_us);
                let before = shown.len() - place > reordered;
                if back_to_us.is_some()
                    || before && back_us > BACK_US && decoded_us < was_decoded_us
                {
                    // One decoded next can show before it.
                    back_to_us = Some(shows_us);
                    continue;
                }
                if shows_us > from_us.saturating_add(TELL_US) {
                    break;
                }
                shown.insert(place, (shows_us, ends_us));
                // Its own B-frames can fill the time before it: then it jumped over nothing.
                let filled = || gaps(&shown, given_us).iter().all(|&(_, us)| us > from_us);
                if shows_us < from_us && filled() {
                    return None;
                }
            }
            count += 1;
        }
        // A pause can come shortly before the stretch, or be inside it: the stretch begins after the
        // gap that is nearest to as long as the times go back.
        let back_us = shown[shown.len() - 1].1.saturating_sub(back_to_us?);
        let mut gaps = gaps(&shown, given_us);
        gaps.retain(|&(long_us, _)| long_us >= back_us / BACK_GAPS);
        let nearest = |&(long_us, _): &(i64, i64)| long_us.abs_diff(back_us);
        let (_, stretch_us) = gaps.into_iter().min_by_key(nearest)?;
        (stretch_us <= from_us).then_some((count, stretch_us))
    }

    /// Whether another picture shows after `packet`'s and by `until_us`, so that `packet`'s is
    /// not the one due then. `packet` is the one [`Self::read`] gave last. How long it says that
    /// it shows does not tell: the file can end with it, or a pause can follow (#394). The second
    /// field that its picture may have in the next packet is no other picture. Reads on for one,
    /// past two of the stream's shown packets at most, and no more than `TELL_BYTES` of the
    /// file, as the sound can go on long after the picture. False also when the later one was
    /// read before this one (a P-frame before its B-frames) or comes further on than that, which
    /// only has this one decoded.
    pub fn another_shows_by(&mut self, packet: &Packet, until_us: i64) -> bool {
        // One that is never shown is not due.
        if packet.is_discarded() {
            return true;
        }
        let Some((start_us, end_us)) = self.span_us(packet) else {
            return false;
        };
        // A second field starts where the first ends: half a length more is past it.
        let after_us = end_us.saturating_add((end_us - start_us) / 2);
        let (mut seen, mut bytes) = (0, 0);
        for i in 0.. {
            if i == self.ahead.len() {
                let next = self.read_file();
                self.ahead.push_back(next);
            }
            let Ok(Some(next)) = &self.ahead[i] else {
                break;
            };
            // SAFETY: ptr is a valid packet for the packet's life.
            bytes += unsafe { (*next.ptr).size } as usize;
            if bytes > TELL_BYTES {
                break;
            }
            if next.stream_index() != packet.stream_index() || next.is_discarded() {
                continue;
            }
            if self
                .packet_time_us(next)
                .is_some_and(|us| (after_us..=until_us).contains(&us))
            {
                return true;
            }
            seen += 1;
            if seen == 2 {
                break;
            }
        }
        false
    }

    /// The file's next packet, with the file's start taken off its times.
    fn read_file(&mut self) -> Result<Option<Packet>, MediaError> {
        let pkt = unsafe { sys::av_packet_alloc() };
        let packet = Packet::new(pkt);
        // Where the reader was in the file at the error before.
        let mut before = None;
        let r = loop {
            let r = unsafe { sys::av_read_frame(self.ctx, pkt) };
            // These two are not always the end of what can be read: asked again, FFmpeg's reader
            // can go on, as after a broken header or among zeros (#442). A failed read stays an
            // error: FFmpeg then answers with it. A failed call leaves the packet blank.
            if r != sys::AVERROR_INVALIDDATA && r != sys::AVERROR_EAGAIN {
                break r;
            }
            // SAFETY: the context is open; asking where it is (1 is `SEEK_CUR`) moves nothing.
            let at = unsafe { sys::avio_seek((*self.ctx).pb, 0, 1) };
            // No further on: the reader would give the same answer for ever.
            if before.is_some_and(|before| at <= before) {
                break r;
            }
            before = Some(at);
        };
        if r == sys::AVERROR_EOF {
            return Ok(None);
        }
        check("read", r)?;
        let start = self.in_stream(packet.stream_index(), self.origin_us);
        // SAFETY: the packet was just read, and nothing else refers to it yet.
        unsafe {
            for time in [&mut (*pkt).pts, &mut (*pkt).dts] {
                if *time != sys::AV_NOPTS_VALUE {
                    *time -= start;
                }
            }
        }
        Ok(Some(packet))
    }

    /// When `packet` shows, in microseconds from the start of the file; `None` when the file
    /// doesn't say.
    pub fn packet_time_us(&self, packet: &Packet) -> Option<i64> {
        self.known_us(packet, packet.pts())
    }

    /// When `packet` is decoded, as [`Self::packet_time_us`].
    fn decoded_us(&self, packet: &Packet) -> Option<i64> {
        self.known_us(packet, unsafe { (*packet.ptr).dts })
    }

    /// When `packet` shows and until when, as [`Self::packet_time_us`]. It shows for no time when
    /// the file doesn't say how long.
    fn span_us(&self, packet: &Packet) -> Option<(i64, i64)> {
        let shows_us = self.packet_time_us(packet)?;
        // SAFETY: ptr is a valid packet for the packet's life.
        let long_us = self.known_us(packet, unsafe { (*packet.ptr).duration })?;
        Some((shows_us, shows_us.saturating_add(long_us)))
    }

    /// `time`, one of `packet`'s own in its stream's time base, in microseconds.
    fn known_us(&self, packet: &Packet, time: i64) -> Option<i64> {
        if time == sys::AV_NOPTS_VALUE {
            return None;
        }
        // SAFETY: the stream lives as long as the demuxer.
        let tb = unsafe { (*self.stream(packet.stream_index())).time_base };
        Some(unsafe { sys::av_rescale_q(time, tb, sys::AV_TIME_BASE_Q) })
    }

    /// Whether the times of `stream` stand still: the file's index of its packets has more than
    /// one entry, and the first and the last have the same time, as in QuickTime files that give
    /// every packet of their sound the time 0 (#334). A seek finds nothing in such a stream.
    pub fn times_stand_still(&self, stream: usize) -> bool {
        let stream = self.stream(stream);
        // SAFETY: the stream lives as long as the demuxer, and its index does not change while
        // the entries are read.
        unsafe {
            let count = sys::avformat_index_get_entries_count(stream);
            if count < 2 {
                return false;
            }
            let first = sys::avformat_index_get_entry(stream, 0);
            let last = sys::avformat_index_get_entry(stream, count - 1);
            !first.is_null() && !last.is_null() && (*first).timestamp == (*last).timestamp
        }
    }

    /// Seeks to the key frame at or before `time_us` in `stream`, a time as
    /// [`Self::packet_time_us`] gives it. Before the first key frame it is the file's start, or
    /// that key frame where FFmpeg finds none before the time.
    pub fn seek(&mut self, stream: usize, time_us: i64) -> Result<(), MediaError> {
        self.ahead.clear();
        self.sought_us = time_us.max(0);
        self.given_us.clear();
        // A transport or program stream has no list of its key frames: FFmpeg lands on whatever
        // packet is there, and a decoder shows nothing before the next key frame (#306).
        let listed = !matches!(self.format_name().as_str(), "mpegts" | "mpeg");
        if listed {
            return self.land(stream, time_us);
        }
        // Only the search for what comes before the time: where that fails, among zeros, the one
        // for what comes after it can get through, and the sound began late (#463).
        let before = sys::AVSEEK_FLAG_BACKWARD;
        if self.stream_info(stream).kind != StreamKind::Video {
            return self
                .search(stream, time_us, before)
                .or_else(|error| self.read_from_before(stream, time_us, error));
        }
        let mut from_us = time_us;
        for back_us in KEY_FRAME_BACK_US {
            from_us = time_us - back_us;
            if let Err(error) = self.search(stream, from_us, before) {
                return self.read_from_before(stream, time_us, error);
            }
            if self.read_to(stream, time_us)? {
                return Ok(());
            }
            // That was the whole file up to the time: its first picture is decoded a little before
            // it shows, so before 0.
            if from_us < -1_000_000 {
                break;
            }
        }
        self.search(stream, from_us, before)
    }

    /// Goes to the key frame at or before `time_us` in a file with a list of them.
    fn land(&mut self, stream: usize, time_us: i64) -> Result<(), MediaError> {
        // An AVI or MP4 cut out of a longer one can start with pictures that need a key frame
        // before them: FFmpeg then finds none before the time, and the file's first one is it
        // (#323).
        self.search(stream, time_us, sys::AVSEEK_FLAG_BACKWARD)
            .or_else(|_| self.search(stream, time_us, 0))
    }

    /// FFmpeg's own seek. With `AVSEEK_FLAG_BACKWARD` in `flags` it goes to a key frame at or
    /// before `time_us` where the file has a list of them, else to the last packet of `stream`
    /// decoded by then. Without it, to the first one from the time on.
    fn search(&mut self, stream: usize, time_us: i64, flags: i32) -> Result<(), MediaError> {
        let ts = self.in_stream(stream, time_us) + self.in_stream(stream, self.origin_us);
        // SAFETY: the context is open.
        check("seek", unsafe {
            sys::av_seek_frame(self.ctx, stream as i32, ts, flags)
        })?;
        Ok(())
    }

    /// Reads on until `stream` is decoded past `time_us` and keeps what [`Self::read`] gives next:
    /// the packets from the last key frame on that shows by then. False when there is none. They
    /// are kept, not read again from there: right after a seek into a program stream FFmpeg gives
    /// a key frame no time. One without a time is passed over.
    fn read_to(&mut self, stream: usize, time_us: i64) -> Result<bool, MediaError> {
        let at = self.in_stream(stream, time_us);
        let mut ahead = VecDeque::new();
        while let Some(packet) = self.read_file()? {
            let ours = packet.stream_index() == stream;
            // SAFETY: the packet was just read.
            let past = ours && unsafe { (*packet.ptr).dts } > at;
            let pts = packet.pts();
            let key = ours && packet.is_key() && pts != sys::AV_NOPTS_VALUE && pts <= at;
            if key {
                ahead.clear();
            }
            if key || !ahead.is_empty() {
                ahead.push_back(Ok(Some(packet)));
            }
            if past {
                break;
            }
        }
        self.ahead = ahead;
        Ok(!self.ahead.is_empty())
    }

    /// The way to `time_us` where FFmpeg's search for a time failed with `error`, as it does in a
    /// transport or program stream when it reads in a stretch of zeros, also for times well before
    /// or behind it (#463). The reader is then where the search gave up: this goes back in the file
    /// from there and reads on to the time, which gets through zeros. Where that reaches the start
    /// of the file and nothing of `stream` is due by then, it is read from its start.
    fn read_from_before(
        &mut self,
        stream: usize,
        time_us: i64,
        error: MediaError,
    ) -> Result<(), MediaError> {
        // SAFETY: the context is open; asking where it is (1 is `SEEK_CUR`) moves nothing.
        let gave_up = unsafe { sys::avio_seek((*self.ctx).pb, 0, 1) };
        for back in BACK_BYTES {
            let from = (gave_up - back).max(0);
            self.land_at_byte(stream, from)?;
            if self.read_to(stream, time_us)? {
                return Ok(());
            }
            if from == 0 {
                return self.land_at_byte(stream, 0);
            }
        }
        Err(error)
    }

    /// Goes to the byte `at` of the file.
    fn land_at_byte(&mut self, stream: usize, at: i64) -> Result<(), MediaError> {
        // SAFETY: the context is open.
        check("seek", unsafe {
            sys::av_seek_frame(self.ctx, stream as i32, at, sys::AVSEEK_FLAG_BYTE)
        })?;
        Ok(())
    }

    /// `us` in the time base of `stream`.
    fn in_stream(&self, stream: usize, us: i64) -> i64 {
        // SAFETY: the stream lives as long as the demuxer.
        unsafe { sys::av_rescale_q(us, sys::AV_TIME_BASE_Q, (*self.stream(stream)).time_base) }
    }
}

impl Drop for Demuxer {
    fn drop(&mut self) {
        unsafe { sys::avformat_close_input(&mut self.ctx) };
    }
}

/// Where nothing shows for more than [`STEP_US`] between `until_us` and the last of `shown`, which
/// is when packets show and until when, in order: how long each gap is and when it ends.
fn gaps(shown: &[(i64, i64)], mut until_us: i64) -> Vec<(i64, i64)> {
    let mut gaps = Vec::new();
    for &(shows_us, ends_us) in shown {
        let long_us = shows_us.saturating_sub(until_us);
        if long_us > STEP_US {
            gaps.push((long_us, shows_us));
        }
        until_us = until_us.max(ends_us);
    }
    gaps
}

pub(crate) fn cstr(p: *const std::ffi::c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(p) }
            .to_string_lossy()
            .into_owned()
    }
}

/// The clockwise rotation (0, 90, 180, 270) that shows a picture upright, from a display
/// matrix's side data (null: none).
///
/// # Safety
/// `side` is null or valid side data.
unsafe fn rotation_of(side: *const sys::AVPacketSideData) -> i32 {
    unsafe {
        if side.is_null() || (*side).size < 36 {
            return 0;
        }
        let angle = sys::av_display_rotation_get((*side).data as *const i32);
        if angle.is_nan() {
            0
        } else {
            ((-angle).round() as i32).rem_euclid(360)
        }
    }
}

#[cfg(test)]
// The unit tests make only some of its copies.
#[allow(dead_code)]
#[path = "../tests/common/wrong_time.rs"]
mod wrong_time;

#[cfg(test)]
mod tests {
    use std::ffi::{c_int, c_void};
    use std::path::{Path, PathBuf};

    use super::wrong_time::{CLUSTER_MS, late_inside, slower, unfinished, written};
    use super::*;

    fn media(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/media")
            .join(name)
    }

    /// One picture every 8 s: to tell that it is a pause takes the packets of 10 s, not all of the
    /// file's (#376).
    #[test]
    fn a_pause_is_read_past_by_10_s() {
        let mut demuxer = Demuxer::open(&media("slides.mkv")).unwrap();
        let mut most = 0;
        while demuxer.read().unwrap().is_some() {
            most = most.max(demuxer.ahead.len());
        }
        // Up to the first one more than 10 s on: B-frames come before it.
        assert!((1..=4).contains(&most), "{most} packets in memory");
    }

    /// Six pictures a second: each P-frame shows half a second after the one before it, and the
    /// B-frames between them, decoded next, tell that it is no pause. No more is read (#376).
    #[test]
    fn a_picture_is_read_past_by_its_own_b_frames() {
        let numbers = late_inside(&media("frame-numbers.mkv"), &[]);
        let file = written(slower(numbers, 10));
        let mut demuxer = Demuxer::open(&file).unwrap();
        let mut most = 0;
        while demuxer.read().unwrap().is_some() {
            most = most.max(demuxer.ahead.len());
        }
        drop(demuxer);
        std::fs::remove_file(file).ok();
        assert!((1..=3).contains(&most), "{most} packets in memory");
    }

    /// Which packets of the picture are found late, of those from here to the file's end.
    fn late_from_here(demuxer: &mut Demuxer) -> Vec<usize> {
        let picture = demuxer.best_stream(StreamKind::Video);
        let mut late = Vec::new();
        while let Some(packet) = demuxer.read().unwrap() {
            if Some(packet.stream_index()) == picture {
                late.push(packet.late);
            }
        }
        (0..late.len()).filter(|&n| late[n]).collect()
    }

    /// Those of a Matroska file of `bytes`, ten times slower.
    fn late_when_slower(bytes: Vec<u8>) -> Vec<usize> {
        let file = written(slower(bytes, 10));
        let mut demuxer = Demuxer::open(&file).unwrap();
        let late = late_from_here(&mut demuxer);
        drop(demuxer);
        std::fs::remove_file(file).ok();
        late
    }

    /// The pictures from 1 to 1.5 s are 1.2 s late. After a seek that is told from what is read
    /// since then, not before, and also where the first packet is a late one, well before the time
    /// sought (#376).
    #[test]
    fn a_late_stretch_is_told_after_a_seek() {
        let late = late_inside(&media("frame-numbers.mkv"), &[(1_000, 1_200)]);
        let file = written(late);
        let mut demuxer = Demuxer::open(&file).unwrap();
        for (sought_us, late) in [(0, 60..90), (0, 60..90), (1_900_000, 0..30)] {
            demuxer.seek(0, sought_us).unwrap();
            let found = late_from_here(&mut demuxer);
            assert!(found.iter().copied().eq(late), "{sought_us} us: {found:?}");
        }
        drop(demuxer);
        std::fs::remove_file(file).ok();
    }

    /// A stretch from between two B-frames to between two others, at six pictures a second. It is
    /// late by half a second, little more than twice the time that the B-frames take: the gap before
    /// it is less than half as long as the times go back (#376).
    #[test]
    fn a_stretch_late_by_little_more_than_its_b_frames_is_told() {
        let late = late_inside(&media("frame-numbers-between.mkv"), &[(400, 52)]);
        assert!(late_when_slower(late).into_iter().eq(25..64));
    }

    /// Three pictures a second that say they show for 33 ms: there is a gap before each. A stretch
    /// is 2.2 s late, and what is decoded first after it shows four pictures later, after its
    /// B-frames. Counted from there the times go back by hardly more than such a gap (#376).
    #[test]
    fn slow_pictures_before_a_late_stretch_are_not_late() {
        let late = late_inside(&media("bursts-gap.mkv"), &[(CLUSTER_MS[1], 218)]);
        assert!(late_when_slower(late).into_iter().eq(13..23));
    }

    /// A Matroska recording that was never finished says no length. Its packets give it: up to
    /// where the last one ends, that of the sound too, counted from the file's first time (#448).
    #[test]
    fn a_file_that_says_no_length_is_as_long_as_its_packets() {
        for name in [
            "bursts-gap.mkv",
            "bursts-gap.mka",
            "frame-numbers.mkv",
            "frame-numbers-mpeg2.mkv",
            "late-100s.mkv",
        ] {
            let file = written(unfinished(&media(name)));
            let mut demuxer = Demuxer::open(&file).unwrap();
            assert_eq!(demuxer.duration_us(), 0, "{name}");
            let length_us = demuxer.length_us();
            drop(demuxer);
            std::fs::remove_file(file).ok();
            let three_s = 2_998_000..=3_002_000;
            assert!(three_s.contains(&length_us), "{name}: {length_us} us");
        }
    }

    /// `bytes` in a file of their own, whose name ends in `name`.
    fn copy(name: &str, bytes: &[u8]) -> PathBuf {
        let name = format!("clipra-demux-{}-{name}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// How many packets of the stream of `kind` the file at `path` gives, up to its end.
    fn packets_of(path: &Path, kind: StreamKind) -> usize {
        let mut demuxer = Demuxer::open(path).unwrap();
        let stream = demuxer.best_stream(kind);
        let mut packets = 0;
        while let Some(packet) = demuxer.read().unwrap() {
            packets += usize::from(Some(packet.stream_index()) == stream);
        }
        packets
    }

    /// A recording that ends in zeros, as a camera that lost its power might leave it: FFmpeg
    /// answers "try again" for them, with the last picture before them still to come, and with
    /// many of them that answer comes long before the end (#442).
    #[test]
    fn a_recording_that_ends_in_zeros_is_read_to_its_end() {
        let mut bytes = std::fs::read(media("frame-numbers.mts")).unwrap();
        let tail = bytes.len() - bytes.len() / 10;
        bytes[tail..].fill(0);
        for more in [0, 3_000_000] {
            bytes.resize(bytes.len() + more, 0);
            let file = copy("zeros.mts", &bytes);
            let pictures = packets_of(&file, StreamKind::Video);
            std::fs::remove_file(file).ok();
            assert_eq!(pictures, 160, "{more} zeros more");
        }
    }

    /// A raw AAC file that ends inside a packet's header is "invalid data" to FFmpeg there, and
    /// its end all the same. A read that failed stays an error (#442).
    #[test]
    fn a_sound_that_ends_inside_a_header_is_read_to_its_end() {
        let mut bytes = std::fs::read(media("tone.aac")).unwrap();
        bytes.extend_from_within(..3);
        let file = copy("stray.aac", &bytes);
        let whole = packets_of(&media("tone.aac"), StreamKind::Audio);
        assert_eq!(packets_of(&file, StreamKind::Audio), whole);

        let mut demuxer = Demuxer::open(&file).unwrap();
        // SAFETY: the context is open, and so is its file. -5 is `AVERROR(EIO)`.
        unsafe { (*(*demuxer.ctx).pb).error = -5 };
        let error = loop {
            match demuxer.read() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("the failed read is taken for the end"),
                Err(error) => break error,
            }
        };
        drop(demuxer);
        std::fs::remove_file(file).ok();
        assert!(error.unreadable(), "{error}");
    }

    /// Where FFmpeg's search for a time fails, a seek goes back in the file. A read that fails on
    /// the way is an error, not the sign that there is nothing to find (#463).
    #[test]
    fn a_seek_fails_where_the_file_cant_be_read() {
        /// Every read fails with -5, `AVERROR(EIO)`.
        unsafe extern "C" fn fails(_: *mut c_void, _: *mut u8, _: c_int) -> c_int {
            -5
        }
        for kind in [StreamKind::Video, StreamKind::Audio] {
            let mut demuxer = Demuxer::open(&media("frame-numbers.mts")).unwrap();
            let stream = demuxer.best_stream(kind).unwrap();
            // SAFETY: the context is open, and so is its file.
            unsafe { (*(*demuxer.ctx).pb).read_packet = Some(fails) };
            let error = demuxer.seek(stream, 2_000_000).unwrap_err();
            assert!(error.unreadable(), "{kind:?}: {error}");
        }
    }

    /// A header in the middle that says its packet has no bytes: only that packet is lost, and
    /// the sound goes on after it (#442).
    #[test]
    fn a_broken_header_loses_only_its_packet() {
        let mut bytes = std::fs::read(media("tone.aac")).unwrap();
        // Where each packet starts: its header says how many bytes it has, in 13 bits.
        let mut starts = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            starts.push(at);
            let [a, b, c] = [bytes[at + 3], bytes[at + 4], bytes[at + 5]].map(usize::from);
            at += (a & 3) << 11 | b << 3 | c >> 5;
        }
        // One in the last fifth: opening the file reads its beginning.
        let at = starts[starts.len() * 9 / 10];
        bytes[at + 3] &= !3;
        bytes[at + 4] = 0;
        bytes[at + 5] &= 0x1f;
        let file = copy("broken-header.aac", &bytes);
        let whole = packets_of(&media("tone.aac"), StreamKind::Audio);
        let read = packets_of(&file, StreamKind::Audio);
        std::fs::remove_file(file).ok();
        assert_eq!(read, whole - 1);
    }

    /// A file that names its length is not read for it, so an import takes no longer than it has
    /// to (#448).
    #[test]
    fn a_file_that_names_its_length_is_not_read() {
        let mut demuxer = Demuxer::open(&media("bursts-gap.mkv")).unwrap();
        demuxer.length_us();
        assert!(demuxer.read().unwrap().is_some());
    }

    /// The length of a file that starts late is read from its last packets. One that is late is
    /// not the last (#376).
    #[test]
    fn a_late_stretch_makes_no_file_longer() {
        let length_of = |late: &[(u16, u16)]| {
            let mut bytes = late_inside(&media("bursts-gap.mkv"), late);
            // The first cluster's time, of one byte: the file starts 0.2 s late.
            let at = bytes.windows(3).position(|w| w == [0xe7, 0x81, 0x00]);
            bytes[at.unwrap() + 2] = 200;
            let file = written(bytes);
            let mut demuxer = Demuxer::open(&file).unwrap();
            assert!(demuxer.origin_us >= LATE_US, "{} us", demuxer.origin_us);
            let length_us = demuxer.length_us();
            drop(demuxer);
            std::fs::remove_file(file).ok();
            length_us
        };
        let whole_us = length_of(&[]);
        assert!((2_700_000..2_900_000).contains(&whole_us), "{whole_us} us");
        assert_eq!(length_of(&[(CLUSTER_MS[5], 32_768)]), whole_us);
    }
}
