use super::{Change, ChangeBatchV2, Error, Keys, Kind, OVERHEAD, VERSION, Zeroizing};

const MAX_CHANGES: usize = 1024;
const NORMAL_WIRE_LIMIT: usize = 4 * 1024 * 1024;
pub(crate) const FIELD_WIRE_LIMIT: usize = 20_000_000;

impl ChangeBatchV2 {
    /// 长记录独占一批。普通批次按密文实际长度计入封装开销。
    pub(crate) fn pack_field(after: i64, changes: Vec<Change>) -> Result<Vec<Self>, Error> {
        let mut batches = Vec::new();
        let mut batch = Self::empty_field(after)?;
        let mut wire_len = batch.field_wire_len()?;
        for change in changes {
            let change_len =
                Zeroizing::new(serde_json::to_vec(&change).map_err(Error::Json)?).len();
            if !batch.changes.is_empty()
                && (batch.changes.len() == MAX_CHANGES
                    || wire_len + 1 + change_len > NORMAL_WIRE_LIMIT)
            {
                batch.validate_field(wire_len)?;
                let next = Self::empty_field(batch.end())?;
                batches.push(batch);
                batch = next;
                wire_len = batch.field_wire_len()?;
            }
            wire_len += usize::from(!batch.changes.is_empty()) + change_len;
            batch.changes.push(change);
        }
        if !batch.changes.is_empty() {
            batch.validate_field(wire_len)?;
            batches.push(batch);
        }
        Ok(batches)
    }

    fn empty_field(after: i64) -> Result<Self, Error> {
        if after < 0 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            v: VERSION,
            after,
            changes: Vec::new(),
        })
    }

    fn field_wire_len(&self) -> Result<usize, Error> {
        let bytes = Zeroizing::new(serde_json::to_vec(self).map_err(Error::Json)?);
        Ok(bytes.len() + OVERHEAD)
    }

    fn validate_field(&self, wire_len: usize) -> Result<(), Error> {
        self.validate_at_most(MAX_CHANGES)?;
        if wire_len > FIELD_WIRE_LIMIT || (self.changes.len() > 1 && wire_len > NORMAL_WIRE_LIMIT) {
            return Err(Error::Limit);
        }
        Ok(())
    }

    pub(crate) fn seal_field(&self, keys: &Keys, context: &str, code_marks: bool) -> Result<Vec<u8>, Error> {
        if !code_marks { self.check_legacy_wire()?; }
        let bytes = Zeroizing::new(serde_json::to_vec(self).map_err(Error::Json)?);
        self.validate_field(bytes.len() + OVERHEAD)?;
        keys.seal(Kind::Manifest, context.as_bytes(), &bytes, FIELD_WIRE_LIMIT)
            .map_err(Error::Crypto)
    }

    pub(crate) fn open_field(
        keys: &Keys,
        context: &str,
        after: i64,
        wire: &[u8],
    ) -> Result<Self, Error> {
        let bytes = Zeroizing::new(
            keys.open(Kind::Manifest, context.as_bytes(), wire, FIELD_WIRE_LIMIT)
                .map_err(Error::Crypto)?,
        );
        let batch: Self = serde_json::from_slice(&bytes).map_err(Error::Json)?;
        if batch.after != after {
            return Err(Error::Invalid);
        }
        batch.validate_field(wire.len())?;
        Ok(batch)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Field, tests::card};
    use super::*;
    use serde_json::json;

    fn record(seq: i64, text: &str) -> Change {
        let mut change = card(0);
        change.head.id = format!("v2:origin:{seq}");
        change.head.origin_seq = seq;
        change.head.uid = format!("card-{seq}");
        change.fields.get_mut(&Field::Core).unwrap()["text"] = json!(text);
        change
    }

    #[test]
    fn two_thousand_cards_fit_in_two_batches() {
        let changes = (1..=2000).map(|seq| record(seq, "text")).collect();
        let batches = ChangeBatchV2::pack_field(0, changes).unwrap();
        assert_eq!(
            batches
                .iter()
                .map(|batch| (batch.after(), batch.end()))
                .collect::<Vec<_>>(),
            [(0, 1024), (1024, 2000)]
        );
        assert!(
            batches
                .iter()
                .all(|batch| batch.field_wire_len().unwrap() <= NORMAL_WIRE_LIMIT)
        );
        assert!(batches[0].validate().is_err());
    }

    #[test]
    fn large_records_only_exceed_the_normal_budget_alone() {
        let two_mib = "a".repeat(2 * 1024 * 1024);
        let large = "b".repeat(NORMAL_WIRE_LIMIT);
        let batches = ChangeBatchV2::pack_field(
            0,
            vec![
                record(1, &two_mib),
                record(2, &two_mib),
                record(3, &large),
                record(4, "text"),
            ],
        )
        .unwrap();
        assert_eq!(
            batches
                .iter()
                .map(|batch| batch.changes().len())
                .collect::<Vec<_>>(),
            [1; 4]
        );
        assert!(batches[2].field_wire_len().unwrap() > NORMAL_WIRE_LIMIT);
        assert!(
            ChangeBatchV2::pack_field(0, vec![record(1, &"x".repeat(FIELD_WIRE_LIMIT))]).is_err()
        );
    }
}
