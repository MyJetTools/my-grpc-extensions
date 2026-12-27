//! Responses which are streamed out of a ready collection. The items are sent by a task of its own
//! through a [`StreamedResponseWriter`], so the client tells a whole response from a cut one: if the
//! client does not read for 30 seconds, or a mapping panics, the stream ends with
//! `Status::internal`.

use std::{pin::Pin, time::Duration};

use my_logger::LogEventCtx;

use crate::StreamedResponseWriter;

const DEFAULT_SEND_TIMEOUT: Duration = Duration::from_secs(30);

const CHANNEL_SIZE: usize = 100;

pub type SendStream<TDest> = tonic::Response<
    Pin<Box<dyn futures_util::Stream<Item = Result<TDest, tonic::Status>> + Send + Sync + 'static>>,
>;

pub async fn create_empty_stream<TDest>() -> Result<SendStream<TDest>, tonic::Status>
where
    TDest: Send + Sync + 'static,
{
    StreamedResponseWriter::new(1).get_result()
}

pub async fn send_single_item_to_stream<TDest>(
    item: TDest,
) -> Result<SendStream<TDest>, tonic::Status>
where
    TDest: Send + Sync + 'static,
{
    send_items(std::iter::once(item), DEFAULT_SEND_TIMEOUT)
}

#[deprecated(
    note = "please use `send_from_iterator` or `send_from_iterator_with_transformation` instead"
)]
pub async fn send_vec_to_stream<TSrc, TDest>(
    src: impl Iterator<Item = TSrc> + Send + Sync + 'static,
    mapping: impl Fn(TSrc) -> TDest + Send + Sync + 'static,
) -> Result<SendStream<TDest>, tonic::Status>
where
    TSrc: Send + Sync + 'static,
    TDest: Send + Sync + 'static,
{
    send_from_iterator_with_transformation(src, mapping).await
}

pub async fn send_from_iterator_with_transformation<TSrc, TDest>(
    src: impl Iterator<Item = TSrc> + Send + Sync + 'static,
    mapping: impl Fn(TSrc) -> TDest + Send + Sync + 'static,
) -> Result<SendStream<TDest>, tonic::Status>
where
    TSrc: Send + Sync + 'static,
    TDest: Send + Sync + 'static,
{
    send_items(src.map(mapping), DEFAULT_SEND_TIMEOUT)
}

pub async fn send_from_iterator<TSrc, TDest: From<TSrc>>(
    src: impl Iterator<Item = TSrc> + Send + Sync + 'static,
) -> Result<SendStream<TDest>, tonic::Status>
where
    TSrc: Send + Sync + 'static,
    TDest: Send + Sync + 'static,
{
    send_items(src.map(TDest::from), DEFAULT_SEND_TIMEOUT)
}

pub async fn send_vec_to_stream_by_chunks<TSrc, TDest, TDestChunk>(
    src: Vec<TSrc>,
    chunk_size: usize,
    mapping: impl Fn(TSrc) -> TDest + Send + Sync + 'static,
    transform_to_contract: impl Fn(Vec<TDest>) -> TDestChunk + Send + Sync + 'static,
) -> Result<SendStream<TDestChunk>, tonic::Status>
where
    TSrc: Send + Sync + 'static,
    TDest: Send + Sync + 'static,
    TDestChunk: Send + Sync + 'static,
{
    let mut items = src.into_iter().map(mapping);

    let chunks = std::iter::from_fn(move || {
        let chunk: Vec<TDest> = items.by_ref().take(chunk_size.max(1)).collect();

        if chunk.is_empty() {
            return None;
        }

        Some(transform_to_contract(chunk))
    });

    send_items(chunks, DEFAULT_SEND_TIMEOUT)
}

pub async fn send_hash_map_to_stream<TKeySrc, TValueSrc, TDest>(
    src: std::collections::HashMap<TKeySrc, TValueSrc>,
    mapping: impl Fn(TKeySrc, TValueSrc) -> TDest + Send + Sync + 'static,
) -> Result<SendStream<TDest>, tonic::Status>
where
    TKeySrc: Send + Sync + 'static,
    TValueSrc: Send + Sync + 'static,
    TDest: Send + Sync + 'static,
{
    send_items(
        src.into_iter().map(move |(key, value)| mapping(key, value)),
        DEFAULT_SEND_TIMEOUT,
    )
}

fn send_items<TDest: Send + Sync + 'static>(
    items: impl Iterator<Item = TDest> + Send + 'static,
    send_timeout: Duration,
) -> Result<SendStream<TDest>, tonic::Status> {
    let writer = StreamedResponseWriter::new_with_timeout(CHANNEL_SIZE, send_timeout);
    let producer = writer.get_stream_producer();

    tokio::spawn(async move {
        for item in items {
            let Err(err) = producer.send(item).await else {
                continue;
            };

            // The client which has left is not worth a line. The one which has not is told by the
            // error at the end of the stream, and the log is told here.
            if err.is_timeout() {
                my_logger::LOGGER.write_warning(
                    "grpc_server_streams",
                    format!(
                        "The client has not read the stream for {:?}, so it is cut",
                        send_timeout
                    ),
                    LogEventCtx::new().add("Item", std::any::type_name::<TDest>()),
                );
            }

            break;
        }
    });

    writer.get_result()
}

#[cfg(test)]
mod tests {
    use futures_util::StreamExt;

    use super::*;

    async fn read_to_end<TItem>(stream: SendStream<TItem>) -> Vec<Result<TItem, tonic::Code>> {
        stream
            .into_inner()
            .map(|item| item.map_err(|status| status.code()))
            .collect()
            .await
    }

    #[tokio::test]
    async fn every_item_is_sent_and_the_stream_ends_cleanly() {
        let numbers = || 0..250u32;
        let expected: Vec<Result<u64, tonic::Code>> = numbers().map(|itm| Ok(itm as u64)).collect();

        let stream = send_from_iterator::<u32, u64>(numbers()).await.unwrap();
        assert_eq!(read_to_end(stream).await, expected);

        let stream = send_from_iterator_with_transformation(numbers(), |itm| itm as u64)
            .await
            .unwrap();
        assert_eq!(read_to_end(stream).await, expected);

        let stream = send_single_item_to_stream(5u32).await.unwrap();
        assert_eq!(read_to_end(stream).await, vec![Ok(5)]);

        let stream = create_empty_stream::<u32>().await.unwrap();
        assert_eq!(read_to_end(stream).await, vec![]);

        let src = std::collections::HashMap::from([(1u32, 10u32), (2, 20)]);
        let stream = send_hash_map_to_stream(src, |key, value| key + value)
            .await
            .unwrap();
        let mut sent = read_to_end(stream).await;
        sent.sort_by_key(|itm| itm.ok());
        assert_eq!(sent, vec![Ok(11), Ok(22)]);
    }

    #[tokio::test]
    async fn chunks_are_full_up_to_the_last_one() {
        let send = |amount: u32, chunk_size| async move {
            let src: Vec<u32> = (0..amount).collect();
            let stream = send_vec_to_stream_by_chunks(src, chunk_size, |itm| itm, |chunk| chunk)
                .await
                .unwrap();

            let chunks = read_to_end(stream).await;
            chunks
                .into_iter()
                .map(|chunk| chunk.unwrap())
                .collect::<Vec<Vec<u32>>>()
        };

        assert_eq!(send(5, 2).await, vec![vec![0, 1], vec![2, 3], vec![4]]);
        assert_eq!(send(4, 2).await, vec![vec![0, 1], vec![2, 3]]);
        assert_eq!(send(2, 0).await, vec![vec![0], vec![1]]);
        assert_eq!(send(0, 2).await, Vec::<Vec<u32>>::new());
    }

    #[tokio::test]
    async fn a_response_which_could_not_be_sent_whole_ends_with_an_error() {
        let stream = send_items(0..CHANNEL_SIZE * 10, Duration::from_millis(10)).unwrap();

        // The channel gets full, and nobody reads it for longer than the timeout
        tokio::time::sleep(Duration::from_millis(200)).await;

        let sent = read_to_end(stream).await;
        assert_eq!(sent.len(), CHANNEL_SIZE + 1);
        assert_eq!(sent.last(), Some(&Err(tonic::Code::Internal)));
    }

    #[tokio::test]
    async fn a_mapping_which_panics_ends_the_stream_with_an_error() {
        let stream = send_from_iterator_with_transformation(0..10u32, |itm| {
            assert!(itm < 2, "no mapping for {itm}");
            itm
        })
        .await
        .unwrap();

        assert_eq!(
            read_to_end(stream).await,
            vec![Ok(0), Ok(1), Err(tonic::Code::Internal)]
        );
    }
}
