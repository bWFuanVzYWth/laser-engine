//! 域内编号随独占发行器单调递增。线性票据只用于证明，运行期只保存一个整数。
use vstd::prelude::*;
use vstd::resource::set::{GhostSetAuth, GhostSingleton};

verus! {

pub(crate) type Ticket = GhostSingleton<usize>;

pub(crate) struct Counter {
    pub(crate) next: usize,
    pub(crate) _auth: Tracked<GhostSetAuth<usize>>,
}

pub(crate) struct Owner {
    pub(crate) number: usize,
    pub(crate) ticket: Tracked<Ticket>,
}

impl Counter {
    pub(crate) open spec fn valid(&self) -> bool {
        1 <= self.next && self._auth@@ == Set::<usize>::range(1, self.next)
    }

    pub(crate) open spec fn authority(&self) -> vstd::resource::Loc {
        self._auth@.id()
    }

    pub(crate) fn new() -> (out: Self)
        ensures
            out.valid(),
    {
        let tracked (auth, _) = GhostSetAuth::<usize>::new(Set::<usize>::range(1, 1));
        Self { next: 1, _auth: Tracked(auth) }
    }

    pub(crate) fn issue(&mut self) -> (out: Result<Owner, ()>)
        requires
            old(self).valid(),
        ensures
            final(self).valid(),
            final(self).authority() == old(self).authority(),
            out is Ok ==> out->Ok_0.ticket@@ == out->Ok_0.number && out->Ok_0.ticket@.id()
                == final(self).authority() && out->Ok_0.number == old(self).next && final(self).next
                == old(self).next + 1,
            out is Err <==> old(self).next == usize::MAX,
            out is Err ==> final(self).next == old(self).next,
    {
        let number = self.next;
        if number == usize::MAX {
            return Err(());
        }
        self.next += 1;
        proof {
            vstd::set_lib::range_set_properties(1usize, number);
        }
        let tracked ticket = self._auth.borrow_mut().insert(number);
        proof {
            vstd::set_lib::range_set_properties(1usize, self.next);
            assert(self._auth@@ =~= Set::<usize>::range(1, self.next));
        }
        Ok(Owner { number, ticket: Tracked(ticket) })
    }
}

impl Owner {
    pub(crate) fn number(&self) -> (n: usize)
        ensures
            n == self.number,
    {
        self.number
    }
}

} // verus!
#[cfg(test)]
mod tests {
    use super::Counter;

    #[test]
    fn exhausted_issuer_keeps_its_final_number() {
        let mut owners = Counter::new();
        owners.next = usize::MAX - 1;
        assert_eq!(owners.issue().unwrap().number(), usize::MAX - 1);
        assert!(owners.issue().is_err());
        assert!(owners.issue().is_err());
        assert_eq!(owners.next, usize::MAX);
    }
}
