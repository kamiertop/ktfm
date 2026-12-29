mod archive_preview;
mod bookmark_menu;
mod bookmarks;
mod breadcrumb;
mod browser;
#[cfg(target_os = "linux")]
pub(crate) mod chooser;
mod context_menus;
mod directory_properties;
mod embed_terminal;
mod external_terminal;
mod file_area;
mod file_icon;
mod file_item_actions;
mod file_operations;
mod file_table;
mod io_queue;
mod keymap;
mod menu;
#[cfg(target_os = "linux")]
mod open_with;
mod palette;
mod panes;
mod path_editor;
mod preferences;
#[cfg(target_os = "linux")]
mod quick_preview;
mod scripts;
mod sidebar;
mod tabs;
mod tag_menu;
mod tags;
mod terminal_close_dialog;
mod thumbnails;
mod title_bar;
mod trash;
mod update_dialog;
mod video_properties;
mod view;
mod volumes;
mod window_geometry;
mod window_resize;
mod workspace;

pub use file_operations::FileJobs;
pub use view::App;
