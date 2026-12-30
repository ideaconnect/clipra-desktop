use std::ffi::CStr;

use crate::sys;

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("{context}: {message} ({code})")]
    Ffmpeg {
        context: &'static str,
        code: i32,
        message: String,
    },
    #[error("{0}")]
    Unsupported(String),
    #[error("end of stream")]
    Eof,
    /// No picture of a video or photo can be decoded: its packets are damaged (#325) or missing
    /// (#420).
    #[error("no picture can be decoded, the file is damaged")]
    Damaged,
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
}

impl MediaError {
    /// Whether the file can't be opened or read: what the demuxer reports is about the file, what
    /// a decoder reports is damage. The code doesn't tell the two apart (#432).
    pub fn unreadable(&self) -> bool {
        matches!(
            self,
            Self::Ffmpeg {
                context: "open" | "find stream info" | "read" | "seek",
                ..
            }
        )
    }

    pub(crate) fn ffmpeg(context: &'static str, code: i32) -> Self {
        let mut buf = [0 as std::ffi::c_char; 256];
        // SAFETY: the buffer is large enough and NUL-terminated by av_strerror.
        let message = unsafe {
            sys::av_strerror(code, buf.as_mut_ptr(), buf.len());
            CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
        };
        Self::Ffmpeg {
            context,
            code,
            message,
        }
    }
}

/// Turns a negative FFmpeg return code into an error.
pub(crate) fn check(context: &'static str, code: i32) -> Result<i32, MediaError> {
    if code < 0 {
        Err(MediaError::ffmpeg(context, code))
    } else {
        Ok(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The demuxer's steps say that a file can't be read, a decoder's and the others don't,
    /// whatever the code is: invalid data too.
    #[test]
    fn only_the_demuxers_errors_say_that_a_file_cant_be_read() {
        // -5 is `AVERROR(EIO)`.
        for code in [sys::AVERROR_INVALIDDATA, -5] {
            for context in ["open", "find stream info", "read", "seek"] {
                let error = MediaError::ffmpeg(context, code);
                assert!(error.unreadable(), "{error}");
            }
            for context in [
                "decoder parameters",
                "open the decoder",
                "decode",
                "decode audio",
                "resample",
                "write",
            ] {
                let error = MediaError::ffmpeg(context, code);
                assert!(!error.unreadable(), "{error}");
            }
        }
        for error in [
            MediaError::Unsupported("no sound".into()),
            MediaError::Eof,
            MediaError::Damaged,
            MediaError::Io(std::io::ErrorKind::NotFound.into()),
        ] {
            assert!(!error.unreadable(), "{error}");
        }
    }
}
