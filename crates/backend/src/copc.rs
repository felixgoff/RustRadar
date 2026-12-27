//! Laser scans as cloud-optimised files (COPC 1.0: a LAZ file whose points lie in an octree's
//! chunks, listed at its end), read in small parts: [`Copc::read`] its start, [`Copc::page`] the
//! list, [`Copc::points`] one chunk.

use std::io::Cursor;

use laz::laszip::{LazItem, LazVlr};
use laz::record::{LayeredPointRecordDecompressor, RecordDecompressor};
use laz::DecompressionSelection;

/// More points than any chunk has.
const MOST_POINTS: i32 = 5_000_000;

/// Where something is in a file, and its bytes.
pub type Place = (u64, u64);

pub struct Copc {
    scale: [f64; 3],
    offset: [f64; 3],
    /// The octree's west and south, and its side.
    corner: [f64; 2],
    side: f64,
    record: usize,
    items: Vec<LazItem>,
    /// The first page of the list.
    pub list: Place,
}

/// A chunk of points.
#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    /// West, south, east, north.
    pub bounds: [f64; 4],
    pub offset: u64,
    pub size: u64,
    points: u32,
}

/// A first return, noise left out: east, north and height.
pub type Point = [f64; 3];

fn bytes<const N: usize>(from: &[u8], at: usize) -> Result<[u8; N], String> {
    from.get(at..).and_then(|b| b.first_chunk()).copied().ok_or_else(|| format!("a laser file: nothing at {at}"))
}

fn double(from: &[u8], at: usize) -> Result<f64, String> {
    bytes(from, at).map(f64::from_le_bytes)
}

fn int(from: &[u8], at: usize) -> Result<i32, String> {
    bytes(from, at).map(i32::from_le_bytes)
}

fn long(from: &[u8], at: usize) -> Result<u64, String> {
    bytes(from, at).map(u64::from_le_bytes)
}

fn short(from: &[u8], at: usize) -> Result<u16, String> {
    bytes(from, at).map(u16::from_le_bytes)
}

impl Copc {
    /// The start of a file: its header and the records after it.
    pub fn read(head: &[u8]) -> Result<Self, String> {
        // (the format's own places: a 375-byte header, then the COPC record, 54 bytes in)
        if head.get(..4) != Some(b"LASF") || head.get(377..381) != Some(b"copc") {
            return Err("not a cloud-optimised laser file".into());
        }
        let format = bytes::<1>(head, 104)?[0] & 0x3f;
        let record = short(head, 105)? as usize;
        let mut items = None;
        let mut at = 375;
        for _ in 0..int(head, 100)? {
            let len = short(head, at + 20)? as usize;
            if head.get(at + 2..at + 16) == Some(b"laszip encoded") {
                items = Some(LazVlr::from_buffer(head.get(at + 54..at + 54 + len).ok_or("a laser file cut short")?).map_err(|e| e.to_string())?.items().clone());
            }
            at += 54 + len;
        }
        let items = items.ok_or("a laser file that is not packed")?;
        if !(6..=8).contains(&format) || items.iter().map(|i| i.size() as usize).sum::<usize>() != record {
            return Err(format!("a laser file of format {format}, {record} bytes a point"));
        }
        let half = double(head, 429 + 24)?;
        Ok(Copc {
            scale: [double(head, 131)?, double(head, 139)?, double(head, 147)?],
            offset: [double(head, 155)?, double(head, 163)?, double(head, 171)?],
            corner: [double(head, 429)? - half, double(head, 437)? - half],
            side: 2.0 * half,
            record,
            items,
            list: (long(head, 429 + 40)?, long(head, 429 + 48)?),
        })
    }

    /// A page of the list: its chunks, and the pages it goes on to.
    pub fn page(&self, page: &[u8]) -> Result<(Vec<Chunk>, Vec<Place>), String> {
        let (mut chunks, mut pages) = (Vec::new(), Vec::new());
        for e in page.as_chunks::<32>().0 {
            let (level, x, y) = (int(e, 0)?, int(e, 4)?, int(e, 8)?);
            let (offset, size, points) = (long(e, 16)?, int(e, 24)?, int(e, 28)?);
            if points == 0 {
                continue;
            }
            let (true, Ok(size)) = ((-1..MOST_POINTS).contains(&points), u64::try_from(size)) else { return Err(format!("a laser file's list: {points} points, {size} bytes")) };
            if points == -1 {
                pages.push((offset, size));
                continue;
            }
            let side = self.side / f64::from(level).exp2();
            let (west, south) = (self.corner[0] + f64::from(x) * side, self.corner[1] + f64::from(y) * side);
            chunks.push(Chunk { bounds: [west, south, west + side, south + side], offset, size, points: points as u32 });
        }
        Ok((chunks, pages))
    }

    /// The points of a chunk from its bytes.
    pub fn points(&self, chunk: &Chunk, stored: &[u8]) -> Result<Vec<Point>, String> {
        let mut laz = LayeredPointRecordDecompressor::new(Cursor::new(stored));
        laz.set_fields_from(&self.items).map_err(|e| e.to_string())?;
        laz.set_selection(DecompressionSelection::xy_returns_channel().decompress_z().decompress_classification().decompress_flags());
        let mut p = vec![0; self.record];
        let mut out = Vec::new();
        for _ in 0..chunk.points {
            laz.decompress_next(&mut p).map_err(|e| e.to_string())?;
            // (the first return, not withheld, no low or high noise)
            if p[14] & 15 == 1 && p[15] & 4 == 0 && ![7, 18].contains(&p[16]) {
                let at = |k: usize| Ok::<f64, String>(f64::from(int(&p, 4 * k)?) * self.scale[k] + self.offset[k]);
                out.push([at(0)?, at(1)?, at(2)?]);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use laz::laszip::LazItemRecordBuilder;
    use laz::record::{LayeredPointRecordCompressor, RecordCompressor};

    use super::*;

    /// A file of one chunk round `middle`: `points` are first returns, or noise.
    pub(crate) fn file(middle: [f64; 2], half: f64, points: &[(Point, bool)]) -> Vec<u8> {
        let items = LazItemRecordBuilder::default_for_point_format_id(6, 0).unwrap();
        let mut vlr = Vec::new();
        LazVlr::from_laz_items(items.clone()).write_to(&mut vlr).unwrap();
        let mut laz = LayeredPointRecordCompressor::new(Vec::new());
        laz.set_fields_from(&items).unwrap();
        for (point, noise) in points {
            let mut p = [0; 30];
            for k in 0..3 {
                p[4 * k..4 * k + 4].copy_from_slice(&((point[k] * 100.0).round() as i32).to_le_bytes());
            }
            (p[14], p[16]) = (0x11, if *noise { 7 } else { 1 });
            laz.compress_next(&p).unwrap();
        }
        laz.done().unwrap();
        let chunk = laz.into_inner();

        let start = 375 + 54 + 160 + 54 + vlr.len();
        let mut out = vec![0; start];
        let mut put = |at: usize, b: &[u8]| out[at..at + b.len()].copy_from_slice(b);
        put(0, b"LASF");
        put(100, &2u32.to_le_bytes());
        put(104, &[0x86, 30, 0]);
        for k in 0..3 {
            put(131 + 8 * k, &0.01f64.to_le_bytes());
        }
        put(377, b"copc");
        put(375 + 20, &160u16.to_le_bytes());
        for (k, v) in [middle[0], middle[1], 0.0, half].into_iter().enumerate() {
            put(429 + 8 * k, &v.to_le_bytes());
        }
        put(469, &((start + chunk.len()) as u64).to_le_bytes());
        put(477, &32u64.to_le_bytes());
        put(589 + 2, b"laszip encoded");
        put(589 + 20, &(vlr.len() as u16).to_le_bytes());
        put(589 + 54, &vlr);
        out.extend(&chunk);
        out.extend([0; 16]);
        out.extend((start as u64).to_le_bytes());
        out.extend((chunk.len() as i32).to_le_bytes());
        out.extend((points.len() as i32).to_le_bytes());
        out
    }

    fn all(file: &[u8]) -> Vec<Point> {
        let head = Copc::read(file).unwrap();
        let (chunks, pages) = head.page(&file[head.list.0 as usize..][..head.list.1 as usize]).unwrap();
        assert_eq!((chunks.len(), pages), (1, vec![]));
        head.points(&chunks[0], &file[chunks[0].offset as usize..][..chunks[0].size as usize]).unwrap()
    }

    #[test]
    fn a_laser_file_gives_its_points_without_the_noise() {
        let read = all(&file([500.0, 700.0], 50.0, &[([490.25, 710.5, 12.34], false), ([491.0, 711.0, 900.0], true), ([510.0, 690.0, -3.5], false)]));
        assert_eq!(read.len(), 2);
        for (got, want) in read.iter().flatten().zip([490.25, 710.5, 12.34, 510.0, 690.0, -3.5]) {
            assert!((got - want).abs() < 1e-6, "{got} for {want}");
        }
        assert!(Copc::read(b"LASF").is_err() && Copc::read(&[0; 600]).is_err());
    }

    /// The format's own example file, as others write it.
    #[tokio::test]
    #[ignore = "asks a public file"]
    async fn live_example() {
        let http = reqwest::Client::new();
        let part = async |from: u64, size: u64| {
            let ask = http.get("https://s3.amazonaws.com/hobu-lidar/autzen-classified.copc.laz").header("Range", format!("bytes={from}-{}", from + size - 1));
            ask.send().await.unwrap().error_for_status().unwrap().bytes().await.unwrap()
        };
        let start = part(0, 65_536).await;
        let head = Copc::read(&start).unwrap();
        let (chunks, _) = head.page(&part(head.list.0, head.list.1).await).unwrap();
        let (low, high) = ([187, 203, 219].map(|k| double(&start, k).unwrap()), [179, 195, 211].map(|k| double(&start, k).unwrap()));
        for chunk in [&chunks[0], chunks.last().unwrap()] {
            let points = head.points(chunk, &part(chunk.offset, chunk.size).await).unwrap();
            println!("{} of {}: {:?}", points.len(), chunk.points, points.first());
            assert!(!points.is_empty());
            for p in points {
                assert!((0..3).all(|k| p[k] >= low[k] - 0.01 && p[k] <= high[k] + 0.01), "{p:?}");
                let [w, s, e, n] = chunk.bounds;
                assert!(p[0] >= w - 0.1 && p[0] <= e + 0.1 && p[1] >= s - 0.1 && p[1] <= n + 0.1, "{p:?} in {chunk:?}");
            }
        }
    }
}
