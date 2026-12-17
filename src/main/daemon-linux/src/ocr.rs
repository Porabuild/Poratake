use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageReader, Limits};
use poratake_daemon_common::contract::{
    OCR_MODULE, OcrMethod, OcrRecognizeRequest, OcrRecognizeResult,
};
use poratake_daemon_common::protocol::{Request, Response, params, send_response};
use poratake_daemon_common::router::{Module, Reply, method_not_found};
use poratake_daemon_common::tesseract::{ENGLISH, Engine, encode_pgm, is_language_code};
use serde_json::json;

const MAX_DECODED_IMAGE_BYTES: u64 = 512 * 1024 * 1024;

pub struct OcrModule;

impl Module for OcrModule {
    fn name(&self) -> &'static str {
        OCR_MODULE
    }

    fn handle(&mut self, request: &Request) -> Reply {
        match OcrMethod::parse(&request.method) {
            Some(OcrMethod::Recognize) => recognize(request),
            None => method_not_found(&request.method),
        }
    }
}

fn recognize(request: &Request) -> Reply {
    let job = match RecognitionJob::from_request(request) {
        Ok(job) => job,
        Err(error) => return Reply::Now(Err(error)),
    };
    let request_id = request.id.clone();
    let worker = std::thread::Builder::new()
        .name("ocr-recognition".into())
        .spawn(move || {
            let response = match job.run() {
                Ok(result) => Response::success(&request_id, Some(json!(result))),
                Err(error) => {
                    Response::error(&request_id, "OCR_FAILED", &format!("OCR failed: {error}"))
                }
            };
            send_response(response);
        });
    match worker {
        Ok(_) => Reply::Deferred,
        Err(error) => Reply::Now(Err((
            "OCR_FAILED".into(),
            format!("Failed to start OCR: {error}"),
        ))),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RecognitionJob {
    image_path: PathBuf,
    languages: Vec<String>,
}

impl RecognitionJob {
    fn from_request(request: &Request) -> Result<Self, (String, String)> {
        let params: OcrRecognizeRequest = params(request)?;
        if let Some(code) = params.languages.iter().find(|code| !is_language_code(code)) {
            return Err((
                "INVALID_PARAMS".into(),
                format!("Invalid OCR language code: {code}"),
            ));
        }
        if !params.image_path.is_file() {
            return Err((
                "FILE_NOT_FOUND".into(),
                format!("Image file not found: {}", params.image_path.display()),
            ));
        }
        Ok(Self {
            image_path: params.image_path,
            languages: requested_languages(params.languages),
        })
    }

    fn run(self) -> Result<OcrRecognizeResult, String> {
        let engine = Engine::from_env().ok_or("Tesseract is not installed")?;
        let (image, width, height) = greymap(&self.image_path)?;
        engine.recognize_with_boxes(&self.languages, &image, (width, height))
    }
}

fn requested_languages(languages: Vec<String>) -> Vec<String> {
    if languages.is_empty() {
        return vec![ENGLISH.to_string()];
    }
    let mut unique = Vec::with_capacity(languages.len());
    for language in languages {
        if !unique.contains(&language) {
            unique.push(language);
        }
    }
    unique
}

fn greymap(image_path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    let mut reader = ImageReader::open(image_path)
        .map_err(|error| format!("Failed to open image data: {error}"))?
        .with_guessed_format()
        .map_err(|error| format!("Failed to inspect image data: {error}"))?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODED_IMAGE_BYTES);
    reader.limits(limits);
    let decoder = reader
        .into_decoder()
        .map_err(|error| format!("Failed to decode image data: {error}"))?;
    let image = DynamicImage::from_decoder(decoder)
        .map_err(|error| format!("Failed to decode image data: {error}"))?
        .into_luma8();
    let width = image.width();
    let height = image.height();
    let encoded = encode_pgm(width, height, image.as_raw()).map_err(str::to_string)?;
    Ok((encoded, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(params: serde_json::Value) -> Request {
        Request {
            id: "ocr".into(),
            module: OCR_MODULE.into(),
            method: OcrMethod::Recognize.id().into(),
            params: serde_json::from_value(params).expect("request params"),
        }
    }

    fn error_code(reply: Reply) -> String {
        let Reply::Now(Err((code, _))) = reply else {
            panic!("expected an immediate error");
        };
        code
    }

    fn png_path(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("poratake-ocr-{name}-{}.png", std::process::id()));
        image::RgbaImage::from_pixel(3, 2, image::Rgba([255, 255, 255, 255]))
            .save(&path)
            .expect("write PNG");
        path
    }

    #[test]
    fn rejects_language_codes_that_are_not_tessdata_names() {
        let path = png_path("invalid-language");
        let reply = OcrModule.handle(&request(json!({
            "imagePath": path,
            "languages": ["eng", "../../etc/passwd"]
        })));
        let _ = std::fs::remove_file(path);

        assert_eq!(error_code(reply), "INVALID_PARAMS");
    }

    #[test]
    fn rejects_requests_without_an_image_path() {
        assert_eq!(
            error_code(OcrModule.handle(&request(json!({})))),
            "INVALID_PARAMS"
        );
    }

    #[test]
    fn reports_a_missing_image() {
        let reply = OcrModule.handle(&request(json!({
            "imagePath": "/nonexistent/poratake-ocr.png"
        })));

        assert_eq!(error_code(reply), "FILE_NOT_FOUND");
    }

    #[test]
    fn rejects_unknown_methods() {
        let mut unknown = request(json!({}));
        unknown.method = "unknown".into();

        assert_eq!(error_code(OcrModule.handle(&unknown)), "METHOD_NOT_FOUND");
    }

    #[test]
    fn defaults_to_english_and_drops_repeated_languages() {
        assert_eq!(requested_languages(Vec::new()), vec!["eng".to_string()]);
        assert_eq!(
            requested_languages(vec!["rus".into(), "eng".into(), "rus".into()]),
            vec!["rus".to_string(), "eng".to_string()]
        );
    }

    #[test]
    fn converts_a_png_capture_into_a_greymap() {
        let path = png_path("greymap");
        let greymap = greymap(&path);
        let _ = std::fs::remove_file(path);
        let (encoded, width, height) = greymap.expect("greymap");

        assert_eq!((width, height), (3, 2));
        assert_eq!(encoded, b"P5\n3 2\n255\n\xff\xff\xff\xff\xff\xff");
    }
}
