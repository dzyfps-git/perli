//! Windows' own Share sheet, for files and folders: Nearby Sharing, Phone Link, Mail and any app
//! that takes a share. Perli hands over the items; Windows and the app chosen do the rest.

use std::cell::RefCell;
use std::path::PathBuf;

use windows::core::{Interface, HSTRING};
use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
use windows::Foundation::TypedEventHandler;
use windows::Storage::{IStorageItem, StorageFile, StorageFolder};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::IDataTransferManagerInterop;
use windows_collections::IIterable;

/// The items to share, made ready on a worker thread. Storage items are agile, so any thread may
/// use them.
pub struct Items {
    items: Vec<IStorageItem>,
    title: String,
}

unsafe impl Send for Items {}

/// Finds each path as Windows' storage knows it. Slow for a file in the cloud, so never on the
/// window's own thread.
pub fn items(paths: &[PathBuf]) -> windows::core::Result<Items> {
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let name = HSTRING::from(path.as_os_str());
        let item: IStorageItem = if path.is_dir() { StorageFolder::GetFolderFromPathAsync(&name)?.join()?.cast()? } else { StorageFile::GetFileFromPathAsync(&name)?.join()?.cast()? };
        items.push(item);
    }
    let title = match paths {
        [one] => one.file_name().map_or_else(|| one.to_string_lossy().into_owned(), |name| name.to_string_lossy().into_owned()),
        many => format!("{} items", many.len()),
    };
    Ok(Items { items, title })
}

thread_local! {
    /// The handler left on each window by the last share, taken off before the next.
    static LISTENING: RefCell<Vec<(isize, DataTransferManager, i64)>> = const { RefCell::new(Vec::new()) };
}

/// Shows the Share sheet for `items` over `window`. Runs on the window's own thread.
pub fn show(items: Items, window: isize) -> windows::core::Result<()> {
    let interop = windows::core::factory::<DataTransferManager, IDataTransferManagerInterop>()?;
    let hwnd = HWND(window as *mut _);
    let manager: DataTransferManager = unsafe { interop.GetForWindow(hwnd)? };
    LISTENING.with_borrow_mut(|listening| {
        listening.retain(|(owner, manager, token)| {
            if *owner == window {
                let _ = manager.RemoveDataRequested(*token);
                return false;
            }
            true
        });
    });
    let shared = items;
    let token = manager.DataRequested(&TypedEventHandler::<DataTransferManager, DataRequestedEventArgs>::new(move |_, asked| {
        // Named whole, so the closure holds `Items` (which may cross threads), not its fields.
        let shared = &shared;
        let data = asked.ok()?.Request()?.Data()?;
        data.Properties()?.SetTitle(&HSTRING::from(&shared.title))?;
        let list: Vec<Option<IStorageItem>> = shared.items.iter().cloned().map(Some).collect();
        data.SetStorageItemsReadOnly(&IIterable::from(list))
    }))?;
    LISTENING.with_borrow_mut(|listening| listening.push((window, manager, token)));
    unsafe { interop.ShowShareUIForWindow(hwnd) }
}
