//! The object store layer on the S3 server of the dev stack.

use std::time::Duration;

use anyhow::Result;
use bytes::Bytes;
use chrono::Utc;
use futures_util::TryStreamExt;
use shelter::config::Secret;
use shelter::name::Algorithm;
use shelter::storage::{Key, Listed, MIN_PART_SIZE, Store, refused_write};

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
async fn hashes_an_object() -> Result<()> {
    let store = dev_store();
    let key = Key::random();
    store.put(&key, Bytes::from_static(b"abc")).await?;

    let digest = store.digest(&key, Algorithm::Sha256).await?;
    assert_eq!(
        digest.as_str(),
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    store.delete(&key).await?;
    assert!(store.digest(&key, Algorithm::Sha256).await.is_err());
    Ok(())
}

#[tokio::test]
async fn lists_its_objects_in_the_order_of_their_keys() -> Result<()> {
    let store = dev_store();
    let mut keys = Vec::new();
    for _ in 0..3 {
        let key = Key::random();
        store.put(&key, Bytes::from_static(b"content")).await?;
        keys.push(key);
    }
    let unfinished = Key::random();
    let upload = store.create_multipart(&unfinished).await?;

    let listed: Vec<Listed> = store.list().try_collect().await?;
    let names: Vec<&str> = listed.iter().map(|object| object.key.as_str()).collect();
    assert!(names.is_sorted_by(|a, b| a < b));
    assert!(!names.contains(&unfinished.as_str()));
    let now = Utc::now();
    for key in &keys {
        let object = listed.iter().find(|object| object.key == *key).unwrap();
        let age = (now - object.modified).abs().to_std()?;
        assert!(age < Duration::from_secs(3600), "{age:?}");
    }

    for key in &keys {
        store.delete(key).await?;
    }
    store.abort_multipart(&unfinished, &upload).await?;
    let listed: Vec<Listed> = store.list().try_collect().await?;
    assert!(listed.iter().all(|object| !keys.contains(&object.key)));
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

#[tokio::test]
async fn tells_the_writes_that_the_store_refuses_apart() -> Result<()> {
    let mut storage = dev_storage();
    storage.credentials.secret_access_key = Secret::new("0".repeat(64));
    let refusing = Store::new(&storage)?;
    let store = dev_store();
    let key = Key::random();

    let error = refusing.put(&key, filled(1, 1)).await.unwrap_err();
    assert!(refused_write(&error), "{error:#}");
    let error = refusing.create_multipart(&key).await.unwrap_err();
    assert!(refused_write(&error), "{error:#}");
    let upload = store.create_multipart(&key).await?;
    let error = refusing
        .put_part(&key, &upload, 1, filled(1, 1))
        .await
        .unwrap_err();
    assert!(refused_write(&error), "{error:#}");
    let part = store.put_part(&key, &upload, 1, filled(1, 1)).await?;
    let error = refusing
        .complete_multipart(&key, &upload, &[part])
        .await
        .unwrap_err();
    assert!(refused_write(&error), "{error:#}");

    let error = read(&refusing, &key, None).await.unwrap_err();
    assert!(!refused_write(&error), "{error:#}");
    let error = refusing.abort_multipart(&key, &upload).await.unwrap_err();
    assert!(!refused_write(&error), "{error:#}");
    let error = refusing.delete(&key).await.unwrap_err();
    assert!(!refused_write(&error), "{error:#}");
    store.abort_multipart(&key, &upload).await?;
    Ok(())
}
