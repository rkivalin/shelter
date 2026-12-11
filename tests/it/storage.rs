//! The object store layer on the S3 server of the dev stack.

use anyhow::Result;
use bytes::Bytes;
use shelter::config::Secret;
use shelter::storage::{Key, MIN_PART_SIZE, Store};

use crate::common::{dev_storage, dev_store, read};

fn filled(byte: u8, size: u64) -> Bytes {
    Bytes::from(vec![byte; size as usize])
}

#[tokio::test]
async fn reads_back_what_it_wrote() -> Result<()> {
    let store = dev_store();
    let key = Key::random();
    store.put(&key, Bytes::from_static(b"0123456789")).await?;

    assert_eq!(read(&store, &key, None).await?, b"0123456789");
    assert_eq!(read(&store, &key, Some(0..1)).await?, b"0");
    assert_eq!(read(&store, &key, Some(3..7)).await?, b"3456");
    assert_eq!(read(&store, &key, Some(7..10)).await?, b"789");

    let empty = Key::random();
    store.put(&empty, Bytes::new()).await?;
    assert_eq!(read(&store, &empty, None).await?, b"");

    store.delete(&key).await?;
    store.delete(&empty).await?;
    Ok(())
}

#[tokio::test]
async fn fails_to_read_an_object_that_is_not_there() {
    let key = Key::random();
    let error = read(&dev_store(), &key, None).await.unwrap_err();
    assert_eq!(error.to_string(), format!("reading object {key}"));
}

#[tokio::test]
async fn deletes_an_object_whether_or_not_it_is_there() -> Result<()> {
    let store = dev_store();
    let key = Key::random();
    store.put(&key, Bytes::from_static(b"content")).await?;

    store.delete(&key).await?;
    assert!(read(&store, &key, None).await.is_err());
    store.delete(&key).await?;
    Ok(())
}

#[tokio::test]
async fn makes_an_object_out_of_the_parts_of_an_upload() -> Result<()> {
    let store = dev_store();
    let key = Key::random();
    let contents = [
        filled(1, MIN_PART_SIZE),
        filled(2, MIN_PART_SIZE + 1),
        Bytes::from_static(b"the end"),
    ];

    let upload = store.create_multipart(&key).await?;
    let mut parts = Vec::new();
    for (number, content) in (1..).zip(&contents) {
        parts.push(
            store
                .put_part(&key, &upload, number, content.clone())
                .await?,
        );
    }
    assert!(read(&store, &key, None).await.is_err());

    store.complete_multipart(&key, &upload, &parts).await?;
    assert!(read(&store, &key, None).await? == contents.concat());
    assert_eq!(
        read(&store, &key, Some(MIN_PART_SIZE - 2..MIN_PART_SIZE + 2)).await?,
        [1, 1, 2, 2]
    );

    store.delete(&key).await?;
    Ok(())
}

#[tokio::test]
async fn discards_an_aborted_upload() -> Result<()> {
    let store = dev_store();
    let key = Key::random();
    let upload = store.create_multipart(&key).await?;
    let part = store.put_part(&key, &upload, 1, filled(1, 1024)).await?;

    store.abort_multipart(&key, &upload).await?;
    assert!(
        store
            .complete_multipart(&key, &upload, &[part])
            .await
            .is_err()
    );
    assert!(read(&store, &key, None).await.is_err());
    store.abort_multipart(&key, &upload).await?;
    Ok(())
}

#[tokio::test]
async fn fails_to_complete_an_upload_with_a_part_that_was_replaced() -> Result<()> {
    let store = dev_store();
    let key = Key::random();
    let upload = store.create_multipart(&key).await?;
    let replaced = store.put_part(&key, &upload, 1, filled(1, 1024)).await?;
    let part = store.put_part(&key, &upload, 1, filled(2, 1024)).await?;
    assert_ne!(replaced.id, part.id);

    assert!(
        store
            .complete_multipart(&key, &upload, &[replaced])
            .await
            .is_err()
    );
    assert!(read(&store, &key, None).await.is_err());

    store.complete_multipart(&key, &upload, &[part]).await?;
    assert_eq!(read(&store, &key, None).await?, filled(2, 1024));

    store.delete(&key).await?;
    Ok(())
}

#[tokio::test]
async fn fails_without_the_right_credentials() -> Result<()> {
    let mut storage = dev_storage();
    storage.credentials.secret_access_key = Secret::new("0".repeat(64));
    let store = Store::new(&storage)?;

    let key = Key::random();
    let error = store.delete(&key).await.unwrap_err();
    assert_eq!(error.to_string(), format!("deleting object {key}"));
    Ok(())
}
