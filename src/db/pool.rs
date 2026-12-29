//! Idle local connections, kept for the next operation.
//!
//! Opening a connection makes SQLite read and parse the whole schema, and closing the last one
//! checkpoints and deletes the write-ahead log. Keeping a few open avoids both.
use libsql::Connection;
use std::{
    ops::Deref,
    sync::{Arc, Mutex, PoisonError, Weak},
};

/// Connections kept while nobody uses them. More can be in use at once; the rest are closed.
const MAX_IDLE: usize = 8;

#[derive(Default)]
pub(super) struct Pool(Mutex<Vec<Connection>>);
impl Pool {
    /// The connection returned last, whose page cache is warmest.
    pub(super) fn take(&self) -> Option<Connection> {
        self.idle().pop()
    }
    pub(super) fn lend(self: &Arc<Self>, connection: Connection) -> PooledConnection {
        PooledConnection {
            connection: Some(connection),
            pool: Arc::downgrade(self),
        }
    }
    fn idle(&self) -> std::sync::MutexGuard<'_, Vec<Connection>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether nobody reads from a returned connection any more. A row keeps its statement open, and can
/// outlive the loan that it came from. The next user would then share its old view of the database.
///
/// SQLite forgets an interrupt before the next statement, unless another one is still open. The
/// query therefore fails exactly when a row or a result was left.
pub(super) async fn finished(connection: &Connection) -> bool {
    if connection.interrupt().is_err() {
        return false;
    }
    match connection.query("SELECT 1", ()).await {
        Ok(mut rows) => matches!(rows.next().await, Ok(Some(_))),
        Err(_) => false,
    }
}

/// A connection on loan. Dropping it returns it for reuse, unless a transaction is still open.
///
/// Bind it to a variable that outlives the rows and transactions made from it. They do not
/// borrow it, so the compiler cannot check this. A connection whose rows are still open when the
/// next user needs it is closed instead, and reading on from it can then fail.
pub struct PooledConnection {
    connection: Option<Connection>,
    // The pool belongs to its database: a loan that outlives it is closed, not returned.
    pool: Weak<Pool>,
}
impl PooledConnection {
    /// A connection that is closed when it is dropped.
    pub(super) fn unpooled(connection: Connection) -> Self {
        Self {
            connection: Some(connection),
            pool: Weak::new(),
        }
    }
}
impl Deref for PooledConnection {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        match &self.connection {
            Some(connection) => connection,
            None => unreachable!("only drop takes the connection"),
        }
    }
}
impl Drop for PooledConnection {
    fn drop(&mut self) {
        let Some(connection) = self.connection.take() else {
            return;
        };
        // A transaction that outlives the loan owns the connection now and ends it.
        let Some(pool) = self.pool.upgrade().filter(|_| connection.is_autocommit()) else {
            return;
        };
        let mut idle = pool.idle();
        if idle.len() < MAX_IDLE {
            idle.push(connection);
        }
    }
}
