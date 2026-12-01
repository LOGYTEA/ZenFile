//! Windows OLE drag-out (Explorer semantics).
//!
//! `start()` hands a Shell-created `IDataObject` (CF_HDROP) to `DoDragDrop`,
//! so Windows Explorer and any other drop target can accept the files. A
//! custom layered window follows the cursor with a real file icon, the
//! action/count text and a coloured frame (green = move, blue = copy).
//! OLE runs a nested message loop, so this call is BLOCKING and is made once
//! from the UI thread when the drag leaves our window.

use std::path::PathBuf;

include!("native_drag/inc/native_drag_01.rs");
include!("native_drag/inc/native_drag_02.rs");
