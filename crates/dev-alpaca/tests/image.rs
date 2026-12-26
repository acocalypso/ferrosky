// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ImageBytes` and JSON fallback delivered through independent loopback HTTP responses.

use axum::{Router, body::Body, response::Response, routing::get};
use ferrosky_ascom_model::DeviceType;
use ferrosky_core::{error::ErrorKind, frame::FramePool};
use ferrosky_dev_alpaca::transport::{AlpacaClient, DeviceAddress, Endpoint};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

async fn camera(content_type: &'static str, body: Vec<u8>) -> DeviceAddress {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Endpoint::from_socket(listener.local_addr().unwrap()).unwrap();
    let router = Router::new().route(
        "/api/v1/camera/0/imagearray",
        get(move || {
            let chunks = body
                .iter()
                .copied()
                .map(|byte| Ok::<_, std::io::Error>(bytes::Bytes::copy_from_slice(&[byte])))
                .collect::<Vec<_>>();
            async move {
                Response::builder()
                    .header("content-type", content_type)
                    .body(Body::from_stream(futures::stream::iter(chunks)))
                    .unwrap()
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    DeviceAddress {
        endpoint,
        device_type: DeviceType::Camera,
        number: 0,
    }
}

fn client() -> AlpacaClient {
    AlpacaClient::new(1, Duration::from_secs(1), Duration::from_secs(5)).unwrap()
}

fn image_bytes(fields: [u32; 11], samples: &[u8]) -> Vec<u8> {
    fields
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .chain(samples.iter().copied())
        .collect()
}

#[tokio::test]
async fn binary_reorders_mono_columns_into_rows() {
    let pixels = [1_u16, 4, 2, 5, 3, 6]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let body = image_bytes([1, 0, 1, 11, 44, 2, 8, 2, 3, 2, 0], &pixels);
    let address = camera("application/imagebytes", body).await;
    let pool = FramePool::new(1);
    let image = client()
        .image_array(&address, &pool, 6, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((image.width, image.height, image.channels), (3, 2, 1));
    assert_eq!(&*image.pixels, [1, 2, 3, 4, 5, 6]);
    assert_eq!(pool.allocations(), 1);
}

#[tokio::test]
async fn binary_reorders_rgb_without_swapping_channels() {
    let body = image_bytes(
        [1, 0, 1, 11, 44, 2, 6, 3, 2, 2, 3],
        &[1, 2, 3, 7, 8, 9, 4, 5, 6, 10, 11, 12],
    );
    let address = camera("application/imagebytes", body).await;
    let image = client()
        .image_array(&address, &FramePool::new(1), 12, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((image.width, image.height, image.channels), (2, 2, 3));
    assert_eq!(&*image.pixels, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
}

#[tokio::test]
async fn binary_allocates_only_after_validating_dimensions_and_rejects_truncation() {
    let pool = FramePool::new(1);
    let cancel = CancellationToken::new();
    let oversized = camera(
        "application/imagebytes",
        image_bytes([1, 0, 1, 11, 44, 2, 6, 2, 5, 5, 0], &[]),
    )
    .await;
    let error = client()
        .image_array(&oversized, &pool, 6, &cancel)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Driver);
    assert_eq!(pool.allocations(), 0);
    let truncated = camera(
        "application/imagebytes",
        image_bytes([1, 0, 1, 11, 44, 2, 6, 2, 3, 2, 0], &[1, 2]),
    )
    .await;
    let error = client()
        .image_array(&truncated, &pool, 6, &cancel)
        .await
        .unwrap_err();
    assert!(error.message.contains("truncated"));
    assert_eq!(pool.idle_count(), 1);
}

#[tokio::test]
async fn uses_json_fallback_when_binary_is_unavailable() {
    let response = br#"{"ClientTransactionID":1,"ErrorNumber":0,"Value":[[1,4],[2,5],[3,6]],"Rank":2,"Type":2}"#;
    let address = camera("application/json", response.to_vec()).await;
    let image = client()
        .image_array(&address, &FramePool::new(1), 6, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((image.width, image.height, image.channels), (3, 2, 1));
    assert_eq!(&*image.pixels, [1, 2, 3, 4, 5, 6]);
}
