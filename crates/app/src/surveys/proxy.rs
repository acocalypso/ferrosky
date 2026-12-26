// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Offline-first proxy for a fixed list of `HiPS` surveys. Clients name a survey, never an
//! address.
use super::{CoreHandle, MAX_BYTES, PREVIEW, ROOT, fetch};
use ferrosky_hips::{
    Config, Tile,
    cache::{Asset, DiskCache},
};
use ferrosky_proto::{SurveySource, surveys};
use std::{
    collections::HashSet,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// Disk space for the pictures of DSS2 Color, and of each other survey.
const DEFAULT_CACHE: u64 = 256 * 1024 * 1024;
const OTHER_CACHE: u64 = 64 * 1024 * 1024;
/// So many places without a picture are remembered until the daemon ends.
const MAX_EMPTY: usize = 4096;
/// Largest side of a provider picture that is decoded; an Allsky sheet has 1728 x 1856 pixels.
const MAX_SIDE: u32 = 2048;

/// Where a survey lives. The terms of use stand beside the source in `ferrosky_proto::surveys`.
struct Origin<'a> {
    id: &'static str,
    did: &'static str,
    url: &'a str,
    /// Format of the provider. Everything but JPEG is converted before it is stored.
    format: &'static str,
}

const ORIGINS: [Origin<'static>; 6] = [
    Origin {
        id: "dss2-color",
        did: "ivo://CDS/P/DSS2/color",
        url: ROOT,
        format: "jpg",
    },
    Origin {
        id: "dss2-red",
        did: "ivo://CDS/P/DSS2/red",
        url: "https://alasky.cds.unistra.fr/DSS/DSS2Merged",
        format: "jpg",
    },
    Origin {
        id: "sdss9-color",
        did: "ivo://CDS/P/SDSS9/color",
        url: "https://alasky.cds.unistra.fr/SDSS/DR9/color",
        format: "jpg",
    },
    Origin {
        id: "panstarrs-color",
        did: "ivo://CDS/P/PanSTARRS/DR1/color-i-r-g",
        url: "https://alasky.cds.unistra.fr/Pan-STARRS/DR1/color-i-r-g",
        format: "jpg",
    },
    Origin {
        id: "2mass-color",
        did: "ivo://CDS/P/2MASS/color",
        url: "https://alasky.cds.unistra.fr/2MASS/Color",
        format: "jpg",
    },
    Origin {
        id: "nsns-halpha",
        did: "ivo://simg.de/P/NSNS/DR0_2/halpha8",
        url: "https://www.simg.de/nebulae3/dr0_2/halpha8",
        format: "png",
    },
];

fn origin(id: &str) -> Option<&'static Origin<'static>> {
    ORIGINS.iter().find(|origin| origin.id == id)
}

/// The answer to a request for a survey picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SurveyImage {
    /// A JPEG.
    Picture(Vec<u8>),
    /// The survey does not cover this part of the sky.
    Empty,
    /// Not on this computer, and the request asked for stored pictures only.
    NotStored,
}

struct Layer {
    source: SurveySource,
    cache: Arc<Mutex<DiskCache>>,
    empty: Mutex<HashSet<Asset>>,
}

pub(in crate::core) struct Proxy {
    layers: Vec<Layer>,
    slots: [tokio::sync::Mutex<()>; 8],
    client: tokio::sync::OnceCell<reqwest::Client>,
}

impl Proxy {
    /// `root` holds one cache folder for each survey.
    pub(in crate::core) fn new(root: &Path) -> Self {
        let layers = surveys()
            .into_iter()
            .map(|source| {
                let limit = if source.offline {
                    DEFAULT_CACHE
                } else {
                    OTHER_CACHE
                };
                Layer {
                    cache: Arc::new(Mutex::new(DiskCache::new(root.join(&source.id), limit))),
                    empty: Mutex::default(),
                    source,
                }
            })
            .collect();
        Self {
            layers,
            slots: Default::default(),
            client: tokio::sync::OnceCell::default(),
        }
    }

    /// `pinned` is the folder of the explicit downloads of this survey.
    async fn load(
        &self,
        origin: &Origin<'_>,
        pinned: Option<PathBuf>,
        asset: Asset,
        offline: bool,
    ) -> Result<SurveyImage, String> {
        let Origin {
            id, url, format, ..
        } = *origin;
        let layer = self
            .layers
            .iter()
            .find(|layer| layer.source.id == id)
            .ok_or("unknown survey")?;
        let (path, slot) = match asset {
            Asset::Allsky => (PREVIEW.to_owned(), 0),
            Asset::Tile(tile) => (
                Config::new(id, url, layer.source.max_order)
                    .validate()
                    .and_then(|survey| survey.path(tile))
                    .map_err(|e| e.to_string())?,
                usize::try_from(tile.index() % 8).map_err(|e| e.to_string())?,
            ),
        };
        let _request = self.slots[slot].lock().await;
        let empty = || layer.empty.lock().unwrap_or_else(PoisonError::into_inner);
        if empty().contains(&asset) {
            return Ok(SurveyImage::Empty);
        }
        let cache = layer.cache.clone();
        let local = pinned.map(|root| root.join(&path));
        let hit = blocking(move || {
            if let Some(local) = local
                && let Ok(meta) = local.metadata()
                && (4..=MAX_BYTES).contains(&meta.len())
            {
                match std::fs::read(local) {
                    Ok(data) if valid(&data) => return Ok(Some(data)),
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        return Err(e.to_string());
                    }
                    _ => {}
                }
            }
            cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(asset)
                .map(|data| data.filter(|v| valid(v)))
                .map_err(|e| e.to_string())
        })
        .await?;
        if let Some(data) = hit {
            return Ok(SurveyImage::Picture(data));
        }
        if offline {
            return Ok(SurveyImage::NotStored);
        }
        let client = self
            .client
            .get_or_try_init(|| async {
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(Duration::from_secs(20))
                    .build()
            })
            .await
            .map_err(|e| e.to_string())?;
        let remote = path.strip_suffix("jpg").unwrap_or(&path);
        let Some(data) = fetch(client, &format!("{url}/{remote}{format}")).await? else {
            // A whole-sky survey has a picture everywhere, so this is a fault of the provider.
            if layer.source.sky_percent == 100 {
                return Err("survey HTTP 404".into());
            }
            let mut empty = empty();
            if empty.len() >= MAX_EMPTY {
                empty.clear();
            }
            empty.insert(asset);
            return Ok(SurveyImage::Empty);
        };
        let cache = layer.cache.clone();
        blocking(move || {
            let data = if format == "jpg" {
                data
            } else {
                to_jpeg(&data)?
            };
            if !valid(&data) {
                return Err("incomplete survey JPEG".into());
            }
            cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .put(asset, &data)
                .map_err(|e| e.to_string())?;
            Ok(SurveyImage::Picture(data))
        })
        .await
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

pub(super) fn valid(data: &[u8]) -> bool {
    data.starts_with(&[255, 216, 255]) && data.ends_with(&[255, 217])
}

/// Clients only know JPEG tiles. Transparent places become black.
fn to_jpeg(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = image::ImageReader::with_format(Cursor::new(data), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let mut picture = reader.decode().map_err(|e| e.to_string())?.into_rgba8();
    for pixel in picture.pixels_mut() {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel.0[..3] {
            *channel = u8::try_from(u16::from(*channel) * alpha / 255).unwrap_or(u8::MAX);
        }
    }
    let picture = image::DynamicImage::ImageRgba8(picture).into_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)
        .encode_image(&picture)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// The `HiPS` metadata of a survey as the daemon serves it, or `None` for an unknown one.
#[must_use]
pub fn survey_properties(id: &str) -> Option<String> {
    let source = surveys().into_iter().find(|source| source.id == id)?;
    let did = origin(id)?.did;
    Some(format!(
        "creator_did = {did}\nobs_title = {}\nobs_copyright = {}\nobs_copyright_url = {}\n\
         hips_order = {}\nhips_order_min = 0\nhips_tile_width = {}\nhips_tile_format = jpeg\n\
         hips_frame = equatorial\n",
        source.name, source.attribution, source.license_url, source.max_order, source.tile_width
    ))
}

impl CoreHandle {
    /// Resolve a tile or the Allsky sheet of a survey from the fixed list, preferring explicit
    /// downloads over cached bytes.
    ///
    /// # Errors
    /// Unknown survey, invalid tile, filesystem or provider failure.
    pub async fn survey_image(
        &self,
        source: &str,
        tile: Option<(u8, u64)>,
        offline: bool,
    ) -> Result<SurveyImage, String> {
        let origin = origin(source).ok_or("unknown survey")?;
        let key = match tile {
            Some((order, index)) => {
                Asset::Tile(Tile::new(order, index).map_err(|e| e.to_string())?)
            }
            None => Asset::Allsky,
        };
        // Only DSS2 Color can be downloaded for offline use.
        let pinned = (source == ORIGINS[0].id).then(|| self.0.survey_root.clone());
        self.0.survey_proxy.load(origin, pinned, key, offline).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Answer requests one after another and return the paths that were asked for.
    async fn server(answers: Vec<Vec<u8>>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let mut asked = Vec::new();
            for answer in answers {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut buf = [0; 1024];
                let n = socket.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                asked.push(request.split(' ').nth(1).unwrap().to_owned());
                socket.write_all(&answer).await.unwrap();
            }
            asked
        });
        (origin, handle)
    }

    fn answer(status: &str, body: &[u8]) -> Vec<u8> {
        let mut data = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        data.extend_from_slice(body);
        data
    }

    fn tile(order: u8, index: u64) -> Asset {
        Asset::Tile(Tile::new(order, index).unwrap())
    }

    #[tokio::test]
    async fn duplicate_requests_share_one_fetch_and_pinned_images_win() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("pinned");
        let disk = dir.path().join("cache");
        let proxy = Proxy::new(&disk);
        let data = vec![255, 216, 255, 1, 255, 217];
        let (url, handle) = server(vec![answer("200 OK", &data)]).await;
        let origin = Origin {
            url: &url,
            ..ORIGINS[0]
        };
        let fetch = || proxy.load(&origin, Some(root.clone()), Asset::Allsky, false);
        let (a, b) = tokio::join!(fetch(), fetch());
        assert_eq!(handle.await.unwrap(), [format!("/{PREVIEW}")]);
        assert_eq!(a.unwrap(), SurveyImage::Picture(data.clone()));
        assert_eq!(b.unwrap(), SurveyImage::Picture(data.clone()));
        // Another start finds the stored picture; another survey does not see it.
        let proxy = Proxy::new(&disk);
        assert_eq!(
            proxy.load(&origin, None, Asset::Allsky, true).await,
            Ok(SurveyImage::Picture(data))
        );
        assert_eq!(
            proxy.load(&ORIGINS[1], None, Asset::Allsky, true).await,
            Ok(SurveyImage::NotStored)
        );
        let pinned = vec![255, 216, 255, 42, 255, 217];
        super::super::publish(&root.join(PREVIEW), &pinned).unwrap();
        assert_eq!(
            proxy
                .load(&origin, Some(root.clone()), Asset::Allsky, true)
                .await,
            Ok(SurveyImage::Picture(pinned))
        );
    }

    #[tokio::test]
    async fn png_tiles_become_jpeg_and_holes_are_asked_for_once() {
        let dir = tempfile::tempdir().unwrap();
        let proxy = Proxy::new(dir.path());
        let mut png = Vec::new();
        image::RgbaImage::from_fn(8, 8, |x, _| {
            image::Rgba([200, 40, 40, if x < 4 { 255 } else { 0 }])
        })
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        let (url, handle) = server(vec![
            answer("200 OK", &png),
            answer("404 Not Found", b"none"),
            answer("503 Busy", b""),
            answer("200 OK", b"no picture"),
        ])
        .await;
        let origin = Origin {
            url: &url,
            ..ORIGINS[5]
        };
        let load = |index| proxy.load(&origin, None, tile(3, index), false);
        let SurveyImage::Picture(jpeg) = load(20).await.unwrap() else {
            panic!("a picture")
        };
        assert!(valid(&jpeg));
        let picture = image::load_from_memory(&jpeg).unwrap().into_rgb8();
        // The transparent half is black instead of the hidden red.
        assert!(picture.get_pixel(0, 0)[0] > 150 && picture.get_pixel(7, 0)[0] < 60);
        assert_eq!(load(21).await, Ok(SurveyImage::Empty));
        assert_eq!(load(21).await, Ok(SurveyImage::Empty));
        assert!(load(22).await.is_err() && load(23).await.is_err());
        assert_eq!(
            handle.await.unwrap(),
            [20, 21, 22, 23].map(|n| format!("/Norder3/Dir0/Npix{n}.png"))
        );
    }

    #[test]
    fn a_picture_with_huge_dimensions_is_not_decoded() {
        let mut png = Vec::new();
        image::GrayImage::new(MAX_SIDE + 1, 1)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert!(to_jpeg(&png).is_err());
    }

    #[test]
    fn every_survey_has_a_fixed_https_host_and_terms() {
        let list = surveys();
        assert_eq!(list.len(), ORIGINS.len());
        for (source, origin) in list.iter().zip(&ORIGINS) {
            assert_eq!(source.id, origin.id);
            assert!(origin.url.starts_with("https://"));
            assert!(!source.license.is_empty() && source.license_url.starts_with("https://"));
            assert!(survey_properties(&source.id).unwrap().contains(origin.did));
        }
        // Only the default works without internet.
        assert!(list[0].offline && list[1..].iter().all(|source| !source.offline));
        assert!(survey_properties("https://example.org").is_none());
    }

    #[tokio::test]
    #[ignore = "asks the real survey hosts"]
    async fn the_hosts_answer_with_the_expected_sheets() {
        let dir = tempfile::tempdir().unwrap();
        let proxy = Proxy::new(dir.path());
        for origin in &ORIGINS {
            for (asset, size) in [(Asset::Allsky, (1728, 1856)), (tile(3, 200), (512, 512))] {
                let found = proxy.load(origin, None, asset, false).await.unwrap();
                let SurveyImage::Picture(data) = found else {
                    panic!("{}: {found:?}", origin.id)
                };
                let picture = image::load_from_memory(&data).unwrap();
                assert_eq!((picture.width(), picture.height()), size, "{}", origin.id);
                println!("{} {asset:?}: {} bytes", origin.id, data.len());
            }
        }
    }
}
