//! The object graph inside a .prproj. Every top-level element under `PremiereData` is an
//! object with either `ObjectID` (a number, referenced by `ObjectRef`) or `ObjectUID` (a GUID,
//! referenced by `ObjectURef`). Objects nested inside property blobs carry their own private
//! id space, so only top-level objects are indexed.

use crate::xml::{Doc, El};
use std::collections::HashMap;

pub struct Graph<'a> {
    pub root: El<'a>,
    by_id: HashMap<&'a str, El<'a>>,
    by_uid: HashMap<&'a str, El<'a>>,
    /// Binary payloads by `BinaryHash`. Premiere writes each distinct payload once; later
    /// elements with the same hash are left empty.
    blobs: HashMap<&'a str, &'a str>,
}

impl<'a> Graph<'a> {
    pub fn new(doc: &'a Doc) -> Graph<'a> {
        let root = doc.root();
        let mut by_id = HashMap::new();
        let mut by_uid = HashMap::new();
        for c in root.children() {
            if let Some(id) = c.attr("ObjectID") {
                by_id.insert(id, c);
            }
            if let Some(id) = c.attr("ObjectUID") {
                by_uid.insert(id, c);
            }
        }
        let mut blobs = HashMap::new();
        for d in root.descendants() {
            if let Some(h) = d.attr("BinaryHash") {
                if !d.text().is_empty() {
                    blobs.entry(h).or_insert(d.text());
                }
            }
        }
        Graph { root, by_id, by_uid, blobs }
    }

    /// Decoded bytes of a base64 element, following `BinaryHash` when the element is empty.
    pub fn blob(&self, e: El<'a>) -> Option<Vec<u8>> {
        if e.attr("Encoding").is_some_and(|x| x != "base64") {
            return None;
        }
        let text = if e.text().is_empty() { e.attr("BinaryHash").and_then(|h| self.blobs.get(h).copied())? } else { e.text() };
        crate::values::base64(text)
    }

    pub fn by_id(&self, id: &str) -> Option<El<'a>> {
        self.by_id.get(id).copied()
    }
    pub fn by_uid(&self, id: &str) -> Option<El<'a>> {
        self.by_uid.get(id).copied()
    }

    /// The object an element points at through `ObjectRef` or `ObjectURef`.
    pub fn deref(&self, e: El<'a>) -> Option<El<'a>> {
        if let Some(r) = e.attr("ObjectRef") {
            return self.by_id(r);
        }
        if let Some(r) = e.attr("ObjectURef") {
            return self.by_uid(r);
        }
        None
    }

    /// Follow `path` from `e`, then dereference the element found there.
    pub fn follow(&self, e: El<'a>, path: &str) -> Option<El<'a>> {
        self.deref(e.path(path)?)
    }

    /// All top-level objects with this element name.
    pub fn all(&self, name: &'a str) -> impl Iterator<Item = El<'a>> + '_ {
        self.root.children().filter(move |c| c.name() == name)
    }

    /// The id string of an object (`ObjectID` or `ObjectUID`).
    pub fn key(e: El<'a>) -> Option<&'a str> {
        e.attr("ObjectID").or_else(|| e.attr("ObjectUID"))
    }

    /// The key an element refers to (`ObjectRef` or `ObjectURef`).
    pub fn ref_key(e: El<'a>) -> Option<&'a str> {
        e.attr("ObjectRef").or_else(|| e.attr("ObjectURef"))
    }
}
