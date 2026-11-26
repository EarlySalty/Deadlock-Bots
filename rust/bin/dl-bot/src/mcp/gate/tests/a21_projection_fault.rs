//! Fault injection exclusively for the authorized disposable PostgreSQL
//! fixture. This transparent loopback proxy never logs protocol data.
use sqlx::postgres::{PgPoolOptions, PgSslMode};
use sqlx::PgPool;
use std::{
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fault {
    BeforeCommit,
    AfterServerCommit,
}
pub(super) struct Proxy {
    pub pool: PgPool,
    pub fired: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn packet(r: &mut tokio::net::tcp::OwnedReadHalf) -> io::Result<(u8, Vec<u8>)> {
    let tag = r.read_u8().await?;
    let len = r.read_u32().await?;
    if !(4..=64 * 1024 * 1024).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "fixture packet bound",
        ));
    }
    let mut body = vec![0; (len - 4) as usize];
    r.read_exact(&mut body).await?;
    Ok((tag, body))
}
async fn send(w: &mut tokio::net::tcp::OwnedWriteHalf, tag: u8, body: &[u8]) -> io::Result<()> {
    let mut frame = Vec::with_capacity(body.len() + 5);
    frame.push(tag);
    frame.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes());
    frame.extend_from_slice(body);
    w.write_all(&frame).await
}
fn is_commit(tag: u8, body: &[u8]) -> bool {
    if tag == b'Q' {
        return body == b"COMMIT\0" || body == b"COMMIT;\0";
    }
    if tag == b'P' {
        return body
            .split(|b| *b == 0)
            .nth(1)
            .is_some_and(|q| q == b"COMMIT" || q == b"COMMIT;");
    }
    false
}
async fn relay(
    client: TcpStream,
    server: TcpStream,
    fault: Fault,
    fired: Arc<AtomicBool>,
) -> io::Result<()> {
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    let (mut cr, mut cw) = client.into_split();
    let (mut sr, mut sw) = server.into_split();
    let len = cr.read_u32().await?;
    if !(8..=16384).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "fixture startup bound",
        ));
    }
    let mut startup = vec![0; (len - 4) as usize];
    cr.read_exact(&mut startup).await?;
    // Only protocol v3, no SSL negotiation; this test uses local disposable
    // credentials and explicitly disables TLS only for the fixture proxy.
    if startup.get(..4) != Some(&[0, 3, 0, 0]) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "fixture startup protocol",
        ));
    }
    sw.write_u32(len).await?;
    sw.write_all(&startup).await?;
    let front = async {
        loop {
            let (tag, body) = packet(&mut cr).await?;
            if fault == Fault::BeforeCommit
                && is_commit(tag, &body)
                && !fired.swap(true, Ordering::SeqCst)
            {
                // Close both TCP streams BEFORE forwarding COMMIT.
                return Ok::<(), io::Error>(());
            }
            send(&mut sw, tag, &body).await?;
        }
    };
    let back = async {
        loop {
            let (tag, body) = packet(&mut sr).await?;
            if fault == Fault::AfterServerCommit
                && tag == b'C'
                && body == b"COMMIT\0"
                && !fired.swap(true, Ordering::SeqCst)
            {
                // Server actually executed COMMIT; drop its acknowledgement.
                return Ok::<(), io::Error>(());
            }
            send(&mut cw, tag, &body).await?;
        }
    };
    tokio::select! {r=front=>r,r=back=>r}
}
pub(super) async fn start(writer: &PgPool, fault: Fault) -> anyhow::Result<Proxy> {
    anyhow::ensure!(
        std::env::var("TURNIER_TEST_DB_CONFIRM").as_deref() == Ok("throwaway-only"),
        "not disposable"
    );
    let opts = writer.connect_options();
    anyhow::ensure!(
        opts.get_host() == "127.0.0.1"
            && opts
                .get_database()
                .is_some_and(|d| d.starts_with("dlcentral_test_")),
        "not disposable loopback database"
    );
    let target: SocketAddr = format!("127.0.0.1:{}", opts.get_port()).parse()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let fired = Arc::new(AtomicBool::new(false));
    let flag = fired.clone();
    let task = tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let fired = flag.clone();
            tokio::spawn(async move {
                if let Ok(server) = TcpStream::connect(target).await {
                    let _ = relay(client, server, fault, fired).await;
                }
            });
        }
    });
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(
            (*opts)
                .clone()
                .host("127.0.0.1")
                .port(port)
                .ssl_mode(PgSslMode::Disable),
        )
        .await?;
    Ok(Proxy { pool, fired, task })
}
