//! A message that no Rust client can send without `unsafe`: the name of a header is not UTF-8. Any
//! other client can, so this one speaks the protocol of Kafka itself.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Send `payload` with the key `k` to partition 0. Its first header has the name `n\xe4me`, as in
/// Latin-1, and the second one is `trace: abc`.
pub async fn send(topic: &str, payload: &str) {
    let mut record = vec![0, 0, 0];
    record.extend(with_length(b"k"));
    record.extend(with_length(payload.as_bytes()));
    record.push(varint(2));
    for part in [&b"n\xe4me"[..], b"x", b"trace", b"abc"] {
        record.extend(with_length(part));
    }

    // What the checksum covers: from the attributes to the end of the only record.
    let mut checked = vec![0; 2 + 4 + 8 + 8];
    checked.extend([0xff; 8 + 2 + 4]);
    checked.extend(1_i32.to_be_bytes());
    checked.extend(with_length(&record));
    let mut batch = vec![0; 8];
    batch.extend(length(checked.len() + 9));
    batch.extend([0, 0, 0, 0, 2]);
    batch.extend(crc32c(&checked).to_be_bytes());
    batch.extend(checked);

    // `Produce` in version 3, without a name for this client, for one partition of one topic.
    let mut request = vec![0, 0, 0, 3, 0, 0, 0, 7, 0xff, 0xff, 0xff, 0xff, 0, 1];
    request.extend(10_000_i32.to_be_bytes());
    request.extend(1_i32.to_be_bytes());
    request.extend(i16::try_from(topic.len()).unwrap().to_be_bytes());
    request.extend(topic.as_bytes());
    request.extend(1_i32.to_be_bytes());
    request.extend(0_i32.to_be_bytes());
    request.extend(length(batch.len()));
    request.extend(batch);

    let mut broker = TcpStream::connect(super::brokers()).await.unwrap();
    broker.write_all(&length(request.len())).await.unwrap();
    broker.write_all(&request).await.unwrap();
    let size = broker.read_i32().await.unwrap();
    let mut answer = vec![0; usize::try_from(size).unwrap()];
    broker.read_exact(&mut answer).await.unwrap();
    // Behind the error are the offset, the time and how long to wait.
    let error = &answer[answer.len() - 8 - 8 - 4 - 2..][..2];
    assert_eq!(error, [0, 0], "the broker refused it: {answer:?}");
}

fn length(bytes: usize) -> [u8; 4] {
    i32::try_from(bytes).unwrap().to_be_bytes()
}

fn with_length(bytes: &[u8]) -> Vec<u8> {
    [&[varint(bytes.len())], bytes].concat()
}

/// A number in a record. Up to 63 it takes one byte.
fn varint(number: usize) -> u8 {
    assert!(number < 64, "{number} takes more than one byte");
    u8::try_from(number * 2).unwrap()
}

fn crc32c(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0x82f6_3b78 & (crc & 1).wrapping_neg())
        })
    })
}
