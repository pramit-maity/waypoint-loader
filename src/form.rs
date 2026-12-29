use crate::LoadError;
use bytes::Bytes;
use http::HeaderValue;

#[derive(Clone)]
pub struct Post {
    pub(crate) data: Bytes,
    pub(crate) content_type: HeaderValue,
}

pub struct Upload<'a> {
    pub field: &'a str,
    pub filename: &'a str,
    pub data: &'a [u8],
}

impl Post {
    pub fn raw(mime: &str, data: impl Into<Bytes>) -> Result<Self, LoadError> {
        mime.parse::<mime::Mime>()
            .map_err(|_| LoadError::InvalidPost)?;
        Ok(Self {
            content_type: HeaderValue::from_str(mime).map_err(|_| LoadError::InvalidPost)?,
            data: data.into(),
        })
    }

    pub fn form(fields: &[(&str, &str)]) -> Self {
        let data = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields.iter().copied())
            .finish();
        Self {
            content_type: HeaderValue::from_static("application/x-www-form-urlencoded"),
            data: data.into(),
        }
    }

    /// Multipart text fields followed by binary files. Buffered for same-origin 307/308 redirects.
    pub fn multipart(fields: &[(&str, &str)], files: &[Upload<'_>]) -> Result<Self, LoadError> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| LoadError::InvalidPost)?;
        let boundary = format!("webload-{:032x}", u128::from_le_bytes(nonce));
        let mut data = Vec::new();
        let quote = |s: &str| {
            s.replace('%', "%25")
                .replace('"', "%22")
                .replace('\r', "%0D")
                .replace('\n', "%0A")
        };
        for &(key, value) in fields {
            data.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{value}\r\n",quote(key)).as_bytes());
        }
        for file in files {
            let name = file.filename.rsplit(['/', '\\']).next().unwrap_or_default();
            data.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",quote(file.field),quote(name)).as_bytes());
            data.extend_from_slice(file.data);
            data.extend_from_slice(b"\r\n");
        }
        data.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        Self::raw(&format!("multipart/form-data; boundary={boundary}"), data)
    }
}
