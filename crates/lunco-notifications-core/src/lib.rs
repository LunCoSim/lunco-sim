//! Backend-neutral transient notification contracts.

mod notifications;

pub use notifications::{
    NotificationSurfacePlugin, NotificationsPlugin, ScreenNotifications, ShowNotification, Toast,
};
