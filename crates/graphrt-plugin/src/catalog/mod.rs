//! What a plugin catalog is made of, shared by the `graphrt plugin install` of the CLI and by hosts that install
//! plugins themselves (Graphrt Desktop): the index, its freshness, the download of an index or a tarball with a
//! size cap and a timeout, and the extraction of a tarball that refuses every unsafe entry.
//!
//! - [`index`] (feature `catalog-index`): the `index.json` format, plugin specs (`name@version`), the version order
//!   and the platform key.
//! - [`fetch`], [`archive`] and [`freshness`] (feature `catalog`): reading a file over https or from the disk,
//!   unpacking `.tar.gz` and refusing an index older than one already used.

#[cfg(feature = "catalog")]
pub mod archive;
#[cfg(feature = "catalog")]
pub mod fetch;
#[cfg(feature = "catalog")]
pub mod freshness;
pub mod index;
