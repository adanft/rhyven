//! Reading a value the bus handed over, decided once.
//!
//! A `GVariant` is how every D-Bus reply on this machine arrives, and reading one has more edges
//! than it looks: the string accessor returns a borrowed pointer through an out-parameter, returns
//! null when the variant is not the type you assumed, and carries bytes that are not promised to
//! be UTF-8.
//!
//! Six modules had each answered that separately, and no two answers matched. Two never checked
//! the pointer for null. Three never bounded the length. Two replaced invalid UTF-8 with
//! substitutes while two refused it. All six were reading the same kind of value off the same bus.
//!
//! This type is the answer that was already the best of them, moved out of the bus client that
//! happened to hold it. Its accessors check the variant's type before reading it, so a read that
//! would be undefined returns `None` instead of depending on the caller having checked first.

#[cfg(test)]
use std::ffi::CStr;
use std::ffi::{CString, c_char, c_int, c_void};

unsafe extern "C" {
    fn g_variant_get_child_value(value: *mut c_void, index: usize) -> *mut c_void;
    fn g_variant_lookup_value(
        dictionary: *mut c_void,
        key: *const c_char,
        expected: *const c_void,
    ) -> *mut c_void;
    fn g_variant_get_string(value: *mut c_void, length: *mut usize) -> *const c_char;
    fn g_variant_get_byte(value: *mut c_void) -> u8;
    fn g_variant_get_boolean(value: *mut c_void) -> c_int;
    fn g_variant_get_uint16(value: *mut c_void) -> u16;
    fn g_variant_get_uint32(value: *mut c_void) -> u32;
    fn g_variant_get_uint64(value: *mut c_void) -> u64;
    fn g_variant_get_int32(value: *mut c_void) -> i32;
    fn g_variant_get_int64(value: *mut c_void) -> i64;
    fn g_variant_get_double(value: *mut c_void) -> f64;
    fn g_variant_n_children(value: *mut c_void) -> usize;
    fn g_variant_get_fixed_array(
        value: *mut c_void,
        n_elements: *mut usize,
        element_size: usize,
    ) -> *const c_void;
    fn g_variant_is_container(value: *mut c_void) -> c_int;
    fn g_variant_is_of_type(value: *mut c_void, kind: *const c_void) -> c_int;
    fn g_variant_type_checked_(kind: *const c_char) -> *const c_void;
    fn g_variant_ref(value: *mut c_void) -> *mut c_void;
    fn g_variant_unref(value: *mut c_void);
    #[cfg(test)]
    fn g_variant_new_parsed(format: *const c_char, ...) -> *mut c_void;
    #[cfg(test)]
    fn g_variant_ref_sink(value: *mut c_void) -> *mut c_void;
    #[cfg(test)]
    fn g_variant_get_type_string(value: *mut c_void) -> *const c_char;
    #[cfg(test)]
    fn g_variant_print(value: *mut c_void, annotate: c_int) -> *mut c_char;
    #[cfg(test)]
    fn g_free(memory: *mut c_void);
}

/// An owned `GVariant`, unreferenced when it goes out of scope.
///
/// Every read below borrows from a variant rather than taking ownership of what it points at, so
/// the lifetime has to be explicit somewhere. Making it a type means no path can return a string
/// that outlives the memory holding it.
/// An owned GVariant.
///
/// Exposed because one reply on this bus is a shape rather than a value: a menu arrives as a tree
/// of tuples inside arrays inside variants, and the module that understands that tree should be
/// the one that walks it — not a growing set of one-off accessors here that each know one step of
/// somebody else's structure.
pub(crate) struct Variant(*mut c_void);

impl Variant {
    /// Wraps a pointer GLib has just given us ownership of.
    ///
    /// Crate-visible because getting that pointer is somebody else's job: a bus client makes the
    /// call and is handed a reply, and this is where that reply becomes something with a lifetime.
    /// Null is not an error here — it is what GLib returns for a reply that never came — so it
    /// becomes `None` rather than a variant whose drop would hand null back to `g_variant_unref`.
    ///
    /// # Safety
    /// `raw` must be null or a reference to a live `GVariant` that this call takes ownership of.
    /// Nothing is dereferenced here, but the drop releases exactly that reference, so a pointer
    /// that is neither null nor an owned variant is a double free or worse a whole scope later.
    /// While this lived inside one file that argument could be read off the page; crate-visible,
    /// it has to be made by every caller, which is what marking it unsafe asks them to do.
    pub(crate) unsafe fn own(raw: *mut c_void) -> Option<Self> {
        // `then`, not `then_some`: the eager form would build a `Variant(null)` whose drop
        // hands the null to `g_variant_unref`.
        (!raw.is_null()).then(|| Self(raw))
    }

    /// Wraps a pointer somebody else owns, taking a reference of this type's own.
    ///
    /// The other half of [`Self::own`], and the one a callback needs: GDBus hands a method call
    /// its arguments borrowed and releases them when the call returns, so a wrapper that unrefs
    /// on drop would be releasing a reference it never took. Taking one here is what makes the
    /// drop balance, and it costs an atomic increment rather than a copy of the tree.
    ///
    /// # Safety
    /// `raw` must be null or a live `GVariant` the caller has a reference to for this call.
    pub(crate) unsafe fn borrowed(raw: *mut c_void) -> Option<Self> {
        if raw.is_null() {
            return None;
        }
        // SAFETY: the caller guarantees a live variant, so taking a reference is defined and the
        // pointer it returns is the same variant, now owed one release by this wrapper.
        unsafe { Self::own(g_variant_ref(raw)) }
    }

    /// One element of a tuple or the value inside a variant box.
    ///
    /// Bounded here rather than left to GLib. Asking for a child a container does not have is an
    /// assertion failure there, which logs a CRITICAL and aborts outright under
    /// `G_DEBUG=fatal-criticals` — and every caller is a decoder reading whatever a daemon on the
    /// bus chose to send, where a tuple of the wrong length is bad input rather than a bug. The
    /// hand-rolled readers this type replaced each checked the length first; the check belongs
    /// here, once, rather than in each of them again.
    pub(crate) fn child(&self, index: usize) -> Option<Self> {
        if index >= self.count() {
            return None;
        }

        // SAFETY: the index is inside the container, so GLib returns an owned reference.
        unsafe { Self::own(g_variant_get_child_value(self.0, index)) }
    }

    pub(crate) fn is(&self, kind: &str) -> bool {
        let Ok(kind) = CString::new(kind) else {
            return false;
        };
        // SAFETY: both pointers are live and NUL-terminated for the duration of the call.
        unsafe {
            let checked = g_variant_type_checked_(kind.as_ptr());
            !checked.is_null() && g_variant_is_of_type(self.0, checked) != 0
        }
    }

    pub(crate) fn as_string(&self) -> Option<String> {
        if !self.is("s") && !self.is("o") {
            return None;
        }
        let mut length: usize = 0;
        // SAFETY: the variant is a string type, checked above; GLib returns a borrowed pointer
        // valid for as long as this variant lives, and it is copied before returning.
        unsafe {
            let raw = g_variant_get_string(self.0, &mut length);
            if raw.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(raw.cast::<u8>(), length);
            String::from_utf8(bytes.to_vec()).ok()
        }
    }

    /// The text of a string variant, refused outright when it is longer than `limit` bytes.
    ///
    /// The bound is checked against the length GLib reports before anything is copied, which is
    /// the point of having it: a sender that is not this shell chooses how long its strings are,
    /// and one that sends a megabyte should cost a comparison rather than a megabyte. Reading
    /// with [`Self::as_string`] and measuring afterwards has already paid for it.
    pub(crate) fn as_string_within(&self, limit: usize) -> Option<String> {
        if !self.is("s") && !self.is("o") {
            return None;
        }
        let mut length: usize = 0;
        // SAFETY: the variant is a string type, checked above; GLib returns a borrowed pointer
        // valid for as long as this variant lives, and nothing is copied until the length passes.
        unsafe {
            let raw = g_variant_get_string(self.0, &mut length);
            if raw.is_null() || length > limit {
                return None;
            }
            let bytes = std::slice::from_raw_parts(raw.cast::<u8>(), length);
            String::from_utf8(bytes.to_vec()).ok()
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        // SAFETY: as above.
        self.is("b")
            .then(|| unsafe { g_variant_get_boolean(self.0) } != 0)
    }

    pub(crate) fn as_u16(&self) -> Option<u16> {
        // SAFETY: guarded by the type check, which is what makes the read well-defined.
        self.is("q")
            .then(|| unsafe { g_variant_get_uint16(self.0) })
    }

    pub(crate) fn as_u32(&self) -> Option<u32> {
        // SAFETY: guarded by the type check, which is what makes the read well-defined.
        self.is("u")
            .then(|| unsafe { g_variant_get_uint32(self.0) })
    }

    pub(crate) fn as_u64(&self) -> Option<u64> {
        // SAFETY: only the exact unsigned 64-bit variant type reaches this accessor.
        self.is("t")
            .then(|| unsafe { g_variant_get_uint64(self.0) })
    }

    pub(crate) fn as_u8(&self) -> Option<u8> {
        // SAFETY: as above.
        self.is("y").then(|| unsafe { g_variant_get_byte(self.0) })
    }

    pub(crate) fn as_double(&self) -> Option<f64> {
        // SAFETY: the live variant has the double type before its getter runs.
        self.is("d")
            .then(|| unsafe { g_variant_get_double(self.0) })
    }

    pub(crate) fn as_i64(&self) -> Option<i64> {
        // SAFETY: guarded by the type check, which is what makes the read well-defined.
        self.is("x").then(|| unsafe { g_variant_get_int64(self.0) })
    }

    pub(crate) fn as_i32(&self) -> Option<i32> {
        // SAFETY: guarded by the type check, which is what makes the read well-defined.
        self.is("i").then(|| unsafe { g_variant_get_int32(self.0) })
    }

    /// A byte array's contents, without trying to read them as text.
    ///
    /// Read whole rather than element by element, which is not a micro-optimisation. Walking the
    /// array with [`Self::child`] costs an allocation, a length query and a release *per byte*,
    /// and the two callers here are fed by processes that choose the length: a notification's
    /// image hint, capped at four megabytes, measured at a quarter of a second on the thread that
    /// also renders — and it is spent before the mailbox has decided whether to keep the message,
    /// so refusing a flood costs the same as accepting it. Both are one copy now; the tray's
    /// image-array reader checks its own dimensions and byte budget before asking for this copy.
    pub(crate) fn as_bytes(&self) -> Option<Vec<u8>> {
        if !self.is("ay") {
            return None;
        }
        let mut count: usize = 0;
        // SAFETY: the variant is an array of bytes, checked above, so the element size of one
        // matches what GLib will find and the call cannot fail its own type assertion. The
        // pointer it answers with is borrowed from this variant and read before the borrow ends.
        let raw = unsafe { g_variant_get_fixed_array(self.0, &mut count, 1) };
        if raw.is_null() {
            // Null carries two meanings and only one of them is a refusal. An array with nothing
            // in it has no pointer to give — that is an empty answer, not a missing one — while a
            // corrupted serialisation answers null with a count. Telling them apart here is what
            // keeps an empty hint from reading as an absent one.
            return (count == 0).then(Vec::new);
        }
        // SAFETY: GLib promises `count` readable bytes at `raw`, owned by this variant and valid
        // for as long as it lives, which is past the copy on this line.
        Some(unsafe { std::slice::from_raw_parts(raw.cast::<u8>(), count) }.to_vec())
    }

    /// The value a dictionary holds under `key`, unboxed from its variant.
    pub(crate) fn lookup(&self, key: &str) -> Option<Self> {
        if !self.is("a{s*}") {
            return None;
        }
        let key = CString::new(key).ok()?;
        // SAFETY: `self.0` was verified to be a string-keyed dictionary (`a{s*}`), both pointers
        // are live for the call, and GLib returns null or an owned reference.
        let found = unsafe {
            Self::own(g_variant_lookup_value(
                self.0,
                key.as_ptr(),
                std::ptr::null(),
            ))
        }?;
        // Kept as a guard, not as the load-bearing step it reads like: with no expected type
        // GLib already unboxes an `a{sv}` member, which is the shape every caller here passes.
        // What it still covers is a value boxed twice, or a dictionary whose values are declared
        // `v` in some other arrangement — neither of which any caller has met, and both of which
        // would otherwise read back as a variant nobody can turn into a string.
        if found.is("v") {
            return found.child(0);
        }
        Some(found)
    }

    /// How many elements a container holds, and zero for anything that is not one.
    ///
    /// The container check is not decoration. `g_variant_n_children` on a scalar is not a
    /// CRITICAL that logs and carries on — it is a `GLib:ERROR` that aborts the process outright,
    /// so a decoder that counted before it knew the shape would take the whole shell down over a
    /// malformed reply.
    pub(crate) fn count(&self) -> usize {
        // SAFETY: `self.0` is a live variant, and the container check is what makes the count
        // below defined rather than fatal.
        unsafe {
            if g_variant_is_container(self.0) == 0 {
                return 0;
            }
            g_variant_n_children(self.0)
        }
    }

    /// A variant built from GLib's text notation, so a decoder can be exercised against the
    /// exact wire shapes an application sends without a bus to send them over.
    #[cfg(test)]
    pub(crate) fn parsed(text: &str) -> Option<Self> {
        let text = CString::new(text).ok()?;
        // SAFETY: a parsed literal is floating; sinking it is what makes this variant owned, so
        // the drop below releases exactly the reference taken here.
        unsafe { Self::own(g_variant_ref_sink(g_variant_new_parsed(text.as_ptr()))) }
    }

    /// The variant's type signature, for a test that wants the shape in its failure message
    /// rather than only a boolean from [`Self::is`].
    #[cfg(test)]
    pub(crate) fn type_string(&self) -> String {
        // SAFETY: `self.0` is a live variant, and GLib returns a pointer it owns, valid for as
        // long as the variant is — so it is copied here rather than kept.
        unsafe { CStr::from_ptr(g_variant_get_type_string(self.0)) }
            .to_string_lossy()
            .into_owned()
    }

    /// The variant in GLib's text notation — the other end of [`Self::parsed`].
    ///
    /// What a builder's test needs: reading a built value back out of GLib proves the shape that
    /// went in, where asserting about the code that built it only proves the code was run.
    #[cfg(test)]
    pub(crate) fn printed(&self) -> String {
        // SAFETY: `self.0` is a live variant; GLib allocates the text and hands ownership over,
        // which is why it is copied and then freed here.
        unsafe {
            let raw = g_variant_print(self.0, 0);
            let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
            g_free(raw.cast());
            text
        }
    }

    /// A byte array decoded as text, which is how D-Bus carries a name that is not guaranteed to
    /// be valid UTF-8 — a wireless SSID being the example this client actually meets.
    pub(crate) fn as_byte_string(&self) -> Option<String> {
        let bytes = self.as_bytes()?;
        // An SSID is arbitrary bytes by specification. One that is not text is refused rather
        // than shown as replacement characters, since a name nobody can read is not a name.
        String::from_utf8(bytes)
            .ok()
            .filter(|ssid| !ssid.is_empty())
    }
}

impl Drop for Variant {
    fn drop(&mut self) {
        // SAFETY: this type owns exactly one reference, released exactly once.
        unsafe { g_variant_unref(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Variant {
        Variant::parsed(text).expect("GLib parses this literal")
    }

    #[test]
    fn a_string_reads_back_as_its_text() {
        assert_eq!(parsed("'hello'").as_string().as_deref(), Some("hello"));
        assert_eq!(
            parsed("@o '/org/example'").as_string().as_deref(),
            Some("/org/example")
        );
    }

    /// The decision six modules had each answered differently.
    ///
    /// `g_variant_get_string` on a variant that is not a string returns null, and every caller
    /// that dereferenced it without checking was one wrong assumption away from undefined
    /// behaviour. Here the type is checked before the read, so the wrong assumption is a `None`.
    #[test]
    fn reading_a_value_as_the_wrong_type_answers_nothing_rather_than_guessing() {
        let small = parsed("@q 7");
        assert_eq!(small.as_u16(), Some(7));
        assert_eq!(small.as_u32(), None, "a u16 is not a u32");

        let number = parsed("@u 42");
        assert_eq!(number.as_string(), None, "a number is not text");
        assert_eq!(number.as_bool(), None, "a number is not a boolean");
        assert_eq!(number.as_i32(), None, "a u32 is not an i32");
        assert_eq!(number.as_u16(), None, "and it is not a u16 either");
        assert_eq!(number.as_u32(), Some(42), "and it is what it says it is");

        let text = parsed("'42'");
        assert_eq!(
            text.as_u32(),
            None,
            "text that looks like a number is still text"
        );
    }

    #[test]
    fn a_tuple_is_walked_by_position() {
        let tuple = parsed("('name', @u 7, true)");
        assert_eq!(tuple.count(), 3);
        assert_eq!(
            tuple.child(0).and_then(|c| c.as_string()).as_deref(),
            Some("name")
        );
        assert_eq!(tuple.child(1).and_then(|c| c.as_u32()), Some(7));
        assert_eq!(tuple.child(2).and_then(|c| c.as_bool()), Some(true));
    }

    /// A dictionary hands its values back still boxed in a variant; unboxing them is the reason
    /// `lookup` exists rather than callers pairing every lookup with a `child(0)`.
    #[test]
    fn a_dictionary_value_comes_back_unboxed() {
        let dictionary = parsed("{'ssid': <'home'>, 'strength': <@y 80>}");
        assert_eq!(
            dictionary
                .lookup("ssid")
                .and_then(|v| v.as_string())
                .as_deref(),
            Some("home")
        );
        assert_eq!(
            dictionary.lookup("strength").and_then(|v| v.as_u8()),
            Some(80)
        );
        assert!(dictionary.lookup("absent").is_none());
    }

    /// The other divergence: two modules replaced invalid UTF-8 with substitute characters and
    /// two refused it. A wireless name is arbitrary bytes by specification, and one nobody can
    /// read is not a name — so it is refused, and refused the same way everywhere.
    #[test]
    fn a_byte_string_that_is_not_text_is_refused_rather_than_substituted() {
        // Written as an explicit array rather than GLib's `b'...'` notation, which appends a
        // NUL the wire format does not carry: NetworkManager publishes an SSID as raw bytes.
        let home = parsed("[@y 0x68, @y 0x6f, @y 0x6d, @y 0x65]");
        assert_eq!(home.as_byte_string().as_deref(), Some("home"));
        assert_eq!(parsed("[@y 0xff, @y 0xfe]").as_byte_string(), None);
        assert_eq!(
            parsed("@ay []").as_byte_string(),
            None,
            "an empty name is not a name"
        );
    }

    /// Pinned because a comment here used to claim the opposite, and the next person to read it
    /// would otherwise have to build a variant and probe GLib to find out which was true.
    /// Reading past the end of a tuple is what a decoder does when a daemon sends the wrong
    /// shape. It must answer nothing, quietly: GLib's own assertion logs a CRITICAL and aborts
    /// the process under `G_DEBUG=fatal-criticals`, which this suite runs elsewhere.
    #[test]
    fn asking_for_a_child_a_container_does_not_have_answers_nothing() {
        let tuple = parsed("('one', 'two')");
        assert_eq!(tuple.count(), 2);
        assert!(tuple.child(2).is_none());
        assert!(tuple.child(usize::MAX).is_none());

        // A value that is not a container has no children at all.
        assert!(parsed("@u 42").child(0).is_none());
    }

    /// `parsed` and `printed` are the two ends of one round trip, and a builder's test is only
    /// worth anything if the second really reads GLib rather than echoing the first.
    #[test]
    fn a_variant_prints_back_the_shape_and_the_value_it_was_built_from() {
        let tuple = parsed("('Cafe', @u 7)");
        assert_eq!(tuple.type_string(), "(su)");
        assert_eq!(tuple.printed(), "('Cafe', 7)");

        let nested = parsed("{'key-mgmt': <'sae'>}");
        assert_eq!(nested.type_string(), "a{sv}");
        assert!(nested.printed().contains("'key-mgmt': <'sae'>"));
    }

    /// The bound exists for text this shell did not write, so it has to refuse rather than
    /// truncate: half a summary read as if it were whole is worse than none.
    #[test]
    fn a_string_longer_than_its_bound_is_refused_rather_than_cut_short() {
        let text = parsed("'hunter2'");
        assert_eq!(text.as_string_within(7).as_deref(), Some("hunter2"));
        assert_eq!(text.as_string_within(6), None, "one byte over is over");
        assert_eq!(text.as_string_within(0), None);

        // The bound is bytes, not characters, because that is what a sender can inflate.
        let accented = parsed("'ñ'");
        assert_eq!(accented.as_string_within(2).as_deref(), Some("ñ"));
        assert_eq!(
            accented.as_string_within(1),
            None,
            "two bytes, one character"
        );
    }

    /// The type check ahead of the read is what stops GLib being asked the wrong question.
    ///
    /// This assertion passes either way — `g_variant_get_string` on a number returns null and the
    /// null guard catches it — so it does not prove the check is there. What the check buys is
    /// silence: without it GLib logs its own assertion failure, which is fatal under
    /// `G_DEBUG=fatal-criticals`. Proving that needs an isolated child process, the way the
    /// secret agent's ordering test does; until one exists here, this note is what keeps the
    /// check from being deleted as redundant.
    #[test]
    fn a_bounded_read_still_refuses_a_value_that_is_not_text() {
        assert_eq!(parsed("@u 42").as_string_within(usize::MAX), None);
        assert_eq!(parsed("true").as_string_within(usize::MAX), None);
    }

    #[test]
    fn a_dictionary_member_arrives_already_unboxed() {
        let dictionary = parsed("{'id': <'Cafe WiFi'>}");
        let found = dictionary.lookup("id").expect("the member is there");
        assert!(!found.is("v"), "GLib unboxes an a{{sv}} member on lookup");
        assert_eq!(found.as_string().as_deref(), Some("Cafe WiFi"));
    }

    /// And a value boxed a second time is what the guard in `lookup` is actually for.
    #[test]
    fn a_twice_boxed_member_is_unboxed_once_more() {
        let dictionary = parsed("{'id': <<'Cafe WiFi'>>}");
        let found = dictionary.lookup("id").expect("the member is there");
        assert_eq!(found.as_string().as_deref(), Some("Cafe WiFi"));
    }

    #[test]
    fn a_byte_array_is_readable_as_bytes_whether_or_not_it_is_text() {
        assert_eq!(
            parsed("[@y 0xff, @y 0xfe]").as_bytes(),
            Some(vec![0xff, 0xfe])
        );
        assert_eq!(parsed("'not an array'").as_bytes(), None);
    }

    /// The bulk read against the one it replaced, on a run long enough to have an order to get
    /// wrong.
    ///
    /// Whole-array and element-by-element are two different GLib calls over the same bytes, and
    /// the only thing that makes swapping them safe is that they agree — on the values, on their
    /// order, and on the length. Walking the array here is the old implementation, kept as the
    /// thing the new one is measured against rather than as a second way to read a variant.
    #[test]
    fn reading_the_array_whole_says_what_reading_it_a_byte_at_a_time_said() {
        let literal = (0..=255u16)
            .map(|byte| format!("@y {}", byte & 0xff))
            .collect::<Vec<_>>()
            .join(", ");
        let array = parsed(&format!("[{literal}]"));

        let one_at_a_time: Vec<u8> = (0..array.count())
            .filter_map(|index| array.child(index)?.as_u8())
            .collect();

        assert_eq!(array.as_bytes(), Some(one_at_a_time));
    }

    /// An array with nothing in it is an answer, not a missing one.
    ///
    /// GLib has no pointer to hand back for an empty array, so it answers null — the same null it
    /// uses for a serialisation it could not read. A reader that took either for a refusal would
    /// turn a notification carrying an empty image hint into one carrying no hint at all.
    #[test]
    fn an_empty_byte_array_reads_as_no_bytes_rather_than_as_nothing() {
        assert_eq!(parsed("@ay []").as_bytes(), Some(Vec::new()));
    }

    /// Neighbouring array types must still be refused, since the bulk read is told an element
    /// size and would happily believe a wrong one.
    #[test]
    fn an_array_of_something_else_is_not_a_byte_array() {
        assert_eq!(parsed("@au [1, 2, 3]").as_bytes(), None);
        assert_eq!(parsed("['a', 'b']").as_bytes(), None);
        assert_eq!(parsed("@y 7").as_bytes(), None, "one byte is not an array");
    }

    /// A borrowed variant must survive its wrapper, since the borrow is what the caller still
    /// holds. Reading through the copy after it drops is what proves the reference was taken.
    #[test]
    fn borrowing_a_variant_leaves_the_original_readable() {
        let owned = parsed("'shared'");
        // SAFETY: `owned` holds a live reference for the whole of this test.
        let borrowed = unsafe { Variant::borrowed(owned.0) }.expect("a live variant");
        assert_eq!(borrowed.as_string().as_deref(), Some("shared"));
        drop(borrowed);
        assert_eq!(
            owned.as_string().as_deref(),
            Some("shared"),
            "dropping a borrow must not release the reference its owner still holds"
        );
    }

    #[test]
    fn borrowing_nothing_yields_nothing() {
        // SAFETY: null is exactly the input this guards against; nothing is dereferenced.
        assert!(unsafe { Variant::borrowed(std::ptr::null_mut()) }.is_none());
    }

    /// Null is what GLib returns for a reply that never came, and it must not become a variant
    /// whose drop hands null back to `g_variant_unref`.
    #[test]
    fn owning_nothing_yields_nothing() {
        // SAFETY: null is exactly the input this guards against; nothing is dereferenced.
        assert!(unsafe { Variant::own(std::ptr::null_mut()) }.is_none());
    }

    #[test]
    fn lookup_refuses_non_dictionaries_without_triggering_glib_criticals() {
        for raw in ["42", "'hello'", "[1, 2, 3]", "{1: 'one'}", "(1, 'a')"] {
            assert!(
                parsed(raw).lookup("key").is_none(),
                "non-string-dictionary {raw} must return None"
            );
        }
        assert_eq!(
            parsed("{'key': <'value'>}")
                .lookup("key")
                .and_then(|value| value.as_string()),
            Some("value".to_owned())
        );
        assert_eq!(
            parsed("{'iface': {'prop': <true>}}")
                .lookup("iface")
                .and_then(|inner| inner.lookup("prop"))
                .and_then(|value| value.as_bool()),
            Some(true)
        );
    }
}
