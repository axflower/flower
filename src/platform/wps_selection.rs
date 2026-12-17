// WPS can expose a caret for both TSF selection queries. Only consult the
// native object of the verified, focused canvas. Never use the running object
// table, Application.Selection, clipboard, or a document-wide Text property.
mod wps_selection {
    use super::*;
    use windows::core::{BSTR, PCWSTR, VARIANT};
    use windows::Win32::System::Com::{
        IDispatch, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS,
    };
    use windows::Win32::UI::{
        Accessibility::AccessibleObjectFromWindow, Input::KeyboardAndMouse::GetFocus,
        WindowsAndMessaging::*,
    };

    fn require(ok: bool) -> Result<()> {
        ok.then_some(()).ok_or_else(|| E_UNEXPECTED.into())
    }

    struct Object(IDispatch);

    impl Object {
        fn window(canvas: HWND) -> Result<Self> {
            let mut raw = ptr::null_mut();
            unsafe {
                AccessibleObjectFromWindow(
                    canvas,
                    OBJID_NATIVEOM.0 as u32,
                    &IDispatch::IID,
                    &mut raw,
                )?;
                require(!raw.is_null())?;
                Ok(Self(IDispatch::from_raw(raw)))
            }
        }

        fn id(&self, name: &str) -> Result<i32> {
            let name: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
            let mut id = 0;
            unsafe {
                self.0
                    .GetIDsOfNames(&GUID::zeroed(), &PCWSTR(name.as_ptr()), 1, 0, &mut id)?
            };
            Ok(id)
        }

        fn get(&self, name: &str, vt: u16) -> Result<VARIANT> {
            let mut value = VARIANT::default();
            unsafe {
                self.0.Invoke(
                    self.id(name)?,
                    &GUID::zeroed(),
                    0,
                    DISPATCH_PROPERTYGET,
                    &DISPPARAMS::default(),
                    Some(&mut value),
                    None,
                    None,
                )?;
                // Conversion routines can coerce VT_EMPTY to zero or false.
                require(value.as_raw().Anonymous.Anonymous.vt == vt)?;
            }
            Ok(value)
        }

        fn child(&self, name: &str) -> Result<Self> {
            let value = self.get(name, 9)?; // VT_DISPATCH
            unsafe {
                // Borrow only while the owning VARIANT is live, then AddRef.
                let raw = value.as_raw().Anonymous.Anonymous.Anonymous.pdispVal;
                let dispatch =
                    IDispatch::from_raw_borrowed(&raw).ok_or_else(|| Error::from(E_UNEXPECTED))?;
                Ok(Self(dispatch.clone()))
            }
        }

        fn number(&self, name: &str) -> Result<i32> {
            i32::try_from(&self.get(name, 3)?) // VT_I4
        }

        fn flag(&self, name: &str) -> Result<bool> {
            bool::try_from(&self.get(name, 11)?) // VT_BOOL
        }

        fn document(&self) -> Result<IUnknown> {
            self.child("Document")?.0.cast()
        }
    }

    #[derive(PartialEq, Eq)]
    struct Span {
        start: i32,
        end: i32,
    }

    impl Span {
        fn read(obj: &Object) -> Result<Self> {
            let start = obj.number("Start")?;
            let end = obj.number("End")?;
            require(start >= 0 && end > start && end - start <= 1000)?;
            Ok(Self { start, end })
        }

        fn accepts(&self, text: &str) -> bool {
            !text.trim().is_empty()
                && text.chars().count() <= 500
                && text.encode_utf16().count() as i32 == self.end - self.start
                && !text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
        }
    }

    pub(super) struct Selection {
        document: IUnknown,
        span: Span,
        range: Object,
    }

    pub(super) fn capture(
        context: &ITfContext,
        previous: Option<&Selection>,
    ) -> Result<(Selection, String)> {
        let canvas = unsafe { GetFocus() };
        let parent = unsafe { GetAncestor(canvas, GA_PARENT) };
        let focused = || unsafe {
            GetFocus() == canvas
                && GetAncestor(canvas, GA_PARENT) == parent
                && office_document_window(context)
        };
        require(host_name() == "wps.exe" && focused())?;
        let window = Object::window(canvas)?;
        require(window.number("Hwnd")? == parent.0 as i32)?;
        let doc = window.child("Document")?;
        let document = doc.0.cast::<IUnknown>()?;
        if let Some(old) = previous {
            require(old.document == document)?;
        }
        require(
            !doc.flag("ReadOnly")?
                && doc.number("ProtectionType")? == -1
                && !doc.flag("TrackRevisions")?,
        )?;
        let selection = window.child("Selection")?;
        require(selection.document()? == document && selection.number("Type")? == 2)?;
        let range = selection.child("Range")?;
        require(range.document()? == document && range.number("StoryType")? == 1)?;
        let span = Span::read(&range)?;
        if let Some(old) = previous {
            require(
                old.span == span
                    && old.range.document()? == document
                    && Span::read(&old.range)? == span,
            )?;
        }
        for collection in ["FormFields", "Fields", "ContentControls"] {
            require(range.child(collection)?.number("Count")? == 0)?;
        }
        require(window.document()? == document && Span::read(&selection)? == span && focused())?;
        let text = String::from_utf16(BSTR::try_from(&range.get("Text", 8)?)?.as_wide())
            .map_err(|_| Error::from(E_INVALIDARG))?;
        require(
            span.accepts(&text)
                && Span::read(&range)? == span
                && Span::read(&selection)? == span
                && focused(),
        )?;
        Ok((
            Selection {
                document,
                span,
                range,
            },
            text,
        ))
    }

    impl Selection {
        pub(super) fn replace(&self, text: &str, valid: impl FnOnce() -> bool) -> Result<()> {
            let id = self.range.id("Text")?;
            let mut value = VARIANT::from(text);
            let mut put = -3; // DISPID_PROPERTYPUT
            let args = DISPPARAMS {
                rgvarg: &mut value,
                rgdispidNamedArgs: &mut put,
                cArgs: 1,
                cNamedArgs: 1,
            };
            require(valid())?;
            unsafe {
                self.range.0.Invoke(
                    id,
                    &GUID::zeroed(),
                    0,
                    DISPATCH_PROPERTYPUT,
                    &args,
                    None,
                    None,
                    None,
                )
            }
        }
    }

    #[test]
    fn wps_plain_selection_is_bounded_and_exact() {
        for (units, text, allowed) in [
            (2, "正文", true),
            (2, "🙂", true),
            (1, "🙂", false),
            (2, "文", false),
            (1, " ", false),
            (2, "文\u{7}", false),
        ] {
            assert_eq!(
                Span {
                    start: 3,
                    end: 3 + units
                }
                .accepts(text),
                allowed
            );
        }
        assert!(Span {
            start: 0,
            end: 1000
        }
        .accepts(&"🙂".repeat(500)));
        assert!(!Span { start: 0, end: 501 }.accepts(&"字".repeat(501)));
    }
}
