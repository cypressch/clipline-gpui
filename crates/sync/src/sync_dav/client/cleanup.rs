use super::*;

pub(crate) const CLEANUP_ROOTS: [&str; 3] = ["field", "v2", "v2-compat"];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CloudCleanup {
    pub files: u64,
    pub directories: u64,
}

impl Endpoint {
    pub(crate) fn count_cleanup_root(
        &self,
        credentials: (&str, &str),
        root: &str,
    ) -> Result<CloudCleanup, Error> {
        if !CLEANUP_ROOTS.contains(&root) {
            return Err(Error::Path);
        }
        let mut counts = CloudCleanup::default();
        let mut pending = vec![vec![root.to_owned()]];
        while let Some(path) = pending.pop() {
            let segments = path.iter().map(String::as_str).collect::<Vec<_>>();
            let collection = self.target(&segments, true)?;
            let xml =
                match self.request_bounded(Method::List, &segments, credentials, &[], LIST_LIMIT) {
                    Ok(xml) => xml,
                    Err(Error::Http(404)) if path.len() == 1 => continue,
                    Err(error) => return Err(error),
                };
            counts.directories += 1;
            counts.files += parse_files(&collection, &xml, 8192, |_| true)?.len() as u64;
            for name in parse_resources(&collection, &xml, 8192, |_| true, true)? {
                let mut child = path.clone();
                child.push(name);
                pending.push(child);
            }
            if path.len() > 32 || counts.directories + counts.files > 100_000 {
                return Err(Error::Limit);
            }
        }
        Ok(counts)
    }

    pub(crate) fn delete_cleanup_root(
        &self,
        credentials: (&str, &str),
        root: &str,
    ) -> Result<(), Error> {
        self.request_inner(Method::Delete, &[root], credentials, &[], LIST_LIMIT, true)?;
        if self.count_cleanup_root(credentials, root)? != CloudCleanup::default() {
            return Err(Error::Listing);
        }
        Ok(())
    }
}
