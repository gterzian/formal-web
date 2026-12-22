use ipc_messages::indexeddb::IdbName;

use crate::html::DOMStringList;
use crate::webidl::DOMString;

/// <https://w3c.github.io/IndexedDB/#create-a-sorted-name-list>
pub(crate) fn create_a_sorted_name_list(names: &[IdbName]) -> DOMStringList {
    // Step 1: Let sorted be names sorted in ascending order with the code unit less than algorithm.
    let mut sorted = names.to_vec();
    sorted.sort();
    // Step 2: Return a new DOMStringList associated with sorted.
    DOMStringList::new(
        sorted
            .into_iter()
            .map(|name| DOMString::new(name.0))
            .collect(),
    )
}
