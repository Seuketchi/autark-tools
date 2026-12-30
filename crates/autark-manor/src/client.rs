//! The manor service as the widgets see it. There is nothing to write: it only reads the wall.

#[zbus::proxy(
    interface = "org.autark.Manor1",
    default_service = "org.autark.Manor1",
    default_path = "/org/autark/Manor1"
)]
pub trait Manor {
    /// A `model::Snapshot` as JSON: what was last read. Asks the wall nothing.
    fn snapshot(&self) -> zbus::Result<String>;

    /// Call while something of yours shows the manor: the wall is asked only while somebody watches. Calling it
    /// again changes nothing, and it ends with `unwatch` or with your bus connection.
    fn watch(&self) -> zbus::Result<()>;

    fn unwatch(&self) -> zbus::Result<()>;

    /// Reads `address` with `token` (empty for none) once, keeping nothing: `reachable`, `refused` or `offline`.
    /// An address or token no account could have is an error.
    fn test(&self, address: &str, token: &str) -> zbus::Result<String>;

    /// The snapshot (JSON) each time it changes. Listen before `watch`.
    #[zbus(signal)]
    fn changed(&self, snapshot: &str) -> zbus::Result<()>;
}
