// UA sniffing is acceptable here: the app already ships a Rust-side OS plugin for real
// platform decisions, but this file only picks presentation copy (which app name/wording
// to show), so pulling in @tauri-apps/plugin-os for one boolean is not worth a dependency.
export const isWindows =
	typeof navigator !== 'undefined' && navigator.userAgent.includes('Windows');

// The app onboarding launches a pre-installed text editor to demonstrate Harper. Each
// platform ships a different one, keyed the same way `bundle_id` is on that platform.
export const starterApp = isWindows
	? { bundleId: 'notepad.exe', name: 'Notepad' }
	: { bundleId: 'com.apple.TextEdit', name: 'TextEdit' };
