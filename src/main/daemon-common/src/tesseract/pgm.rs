pub fn encode_pgm(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>, &'static str> {
    let pixel_count = usize::try_from(width)
        .ok()
        .zip(usize::try_from(height).ok())
        .and_then(|(width, height)| width.checked_mul(height))
        .filter(|&count| count > 0)
        .ok_or("Image dimensions are invalid")?;
    if pixels.len() != pixel_count {
        return Err("Image pixel data does not match its dimensions");
    }
    let header = format!("P5\n{width} {height}\n255\n");
    let mut encoded = Vec::with_capacity(header.len() + pixel_count);
    encoded.extend_from_slice(header.as_bytes());
    encoded.extend_from_slice(pixels);
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_binary_greymap() {
        assert_eq!(
            encode_pgm(3, 2, &[0, 64, 128, 192, 255, 7]).expect("greymap"),
            b"P5\n3 2\n255\n\x00\x40\x80\xc0\xff\x07"
        );
    }

    #[test]
    fn rejects_empty_or_mismatched_images() {
        assert_eq!(encode_pgm(0, 4, &[]), Err("Image dimensions are invalid"));
        assert_eq!(
            encode_pgm(2, 2, &[0, 0, 0]),
            Err("Image pixel data does not match its dimensions")
        );
    }
}
