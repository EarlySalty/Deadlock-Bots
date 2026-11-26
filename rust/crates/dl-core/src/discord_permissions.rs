pub const VIEW: u64 = 1 << 10;
pub const SEND: u64 = 1 << 11;
pub const SEND_DEPENDENT: u64 = (1 << 12) | (1 << 14) | (1 << 15) | (1 << 17);

pub fn implicit_channel_denies(permissions: u64) -> u64 {
    if permissions & VIEW == 0 {
        0
    } else if permissions & SEND == 0 {
        permissions & !SEND_DEPENDENT
    } else {
        permissions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn send_and_view_implicit_denies_are_identical_for_all_consumers() {
        let bits = VIEW | SEND | SEND_DEPENDENT | (1 << 16);
        assert_eq!(implicit_channel_denies(bits), bits);
        assert_eq!(implicit_channel_denies(bits & !SEND), VIEW | (1 << 16));
        assert_eq!(implicit_channel_denies(bits & !VIEW), 0);
    }
}
