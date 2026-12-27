//! The store in a bucket, over S3. Each call is signed in its URL, for a few minutes: so no error
//! may show one.

use anyhow::{ensure, Context};
use reqwest::blocking::{Client, Response};
use reqwest::StatusCode;
use rusty_s3::{Credentials, S3Action, UrlStyle};
use std::time::Duration;

use crate::config::S3;
use crate::store::{Kind, Store};

/// How long a URL's signature holds. The store looks at it when a call begins.
const SIGNED: Duration = Duration::from_secs(300);
/// So long one call may take.
const CALL: Duration = Duration::from_secs(120);

/// Old answers and marks are for the bucket's own lifecycle rules to let go, under `answers/` and
/// `marks/`.
pub struct Bucket {
    bucket: rusty_s3::Bucket,
    login: Credentials,
    client: Client,
}

impl Bucket {
    /// `login` is `ID SECRET`.
    pub fn new(at: &S3, login: &str) -> anyhow::Result<Self> {
        let (id, secret) = (login.trim().split_once(' ')).context("a login is `ID SECRET`")?;
        let url = at.url.parse().context("the store's url")?;
        let (name, region) = (at.bucket.clone(), at.region.clone());
        let bucket = rusty_s3::Bucket::new(url, UrlStyle::Path, name, region);
        Ok(Self {
            bucket: bucket.context("the store's url")?,
            login: Credentials::new(id, secret),
            // Straight there, as a login goes with it: no proxy, and no redirect.
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .timeout(CALL)
                .build()?,
        })
    }
}

fn name(kind: Kind, key: &str) -> String {
    format!("{}/{key}", kind.name())
}

fn answered(answer: reqwest::Result<Response>, name: &str) -> anyhow::Result<Response> {
    answer
        .map_err(reqwest::Error::without_url)
        .with_context(|| format!("the store's {name}"))
}

impl Store for Bucket {
    fn get(&self, kind: Kind, key: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let name = name(kind, key);
        let url = (self.bucket.get_object(Some(&self.login), &name)).sign(SIGNED);
        let answer = answered(self.client.get(url).send(), &name)?;
        if answer.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let status = answer.status();
        ensure!(status.is_success(), "the store's {name}: {status}");
        let bytes = answer.bytes().map_err(reqwest::Error::without_url)?;
        Ok(Some(bytes.into()))
    }

    fn put(&self, kind: Kind, key: &str, value: &[u8]) -> anyhow::Result<()> {
        let name = name(kind, key);
        let url = (self.bucket.put_object(Some(&self.login), &name)).sign(SIGNED);
        let answer = answered(self.client.put(url).body(value.to_vec()).send(), &name)?;
        let status = answer.status();
        ensure!(status.is_success(), "the store can't keep {name}: {status}");
        Ok(())
    }
}
