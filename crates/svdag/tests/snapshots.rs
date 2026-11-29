use svdag::{Child, DagOwners, Error, NodeDiff, SetCell, ZOrder20x3};

#[test]
fn snapshots_and_uploads_follow_their_owner() -> Result<(), Error> {
    DagOwners::scope(|mut owners| {
        let mut first = owners.create()?;
        let mut other = owners.create()?;
        let path = ZOrder20x3::ZERO;
        let cells = [SetCell {
            path,
            data: u32::MAX,
        }];
        let initial = first.fork_root(first.root())?;
        first.set_cells(first.root(), &cells)?;
        other.set_cells(other.root(), &cells)?;
        let mut diff = NodeDiff::new();
        assert_eq!(diff.between(&first, initial, first.root())?.len(), 10);
        assert!(matches!(
            diff.between(&other, initial, other.root()),
            Err(Error::WrongOwner)
        ));
        assert!(diff.nodes().is_empty());
        assert_eq!(first.view(initial)?.uniform_at(path), Some((0, 20)));
        assert_eq!(
            first.view(first.root())?.uniform_at(path),
            Some((u32::MAX, 0))
        );
        let Child::Ptr(a) = first.root_child(first.root())? else {
            panic!("mixed root expected")
        };
        let Child::Ptr(b) = other.root_child(other.root())? else {
            panic!("mixed root expected")
        };
        assert_ne!(first.node_identity(9, a)?, other.node_identity(9, b)?);
        first.release_root(initial)?;
        let copy = first.fork_root(first.root())?;
        assert!(matches!(first.view(initial), Err(Error::RootMissing)));
        first.release_root(copy)?;
        let old = first.root();
        drop(first);
        assert!(matches!(owners.create()?.view(old), Err(Error::WrongOwner)));
        Ok(())
    })
}
