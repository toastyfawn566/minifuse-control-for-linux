// SPDX-License-Identifier: GPL-2.0-only
/*
 * Send one MiniFuse feature command while snd-usb-audio keeps the card.
 * Userspace usbfs has to unbind the audio interfaces to do the same transfer,
 * and that is what mutes the microphone. This node writes the transfer from
 * the kernel, so playback and capture stay up.
 *
 * Write "<wValue> <0|1>" . wValue is (feature << 8) | channel.
 * MiniFuse 2: inst 1 is 0000, inst 2 is 0001, phantom is 0400, direct mono is 0500.
 */

#include <linux/fs.h>
#include <linux/kernel.h>
#include <linux/miscdevice.h>
#include <linux/module.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/usb.h>

#define MINIFUSE_VID 0x1c75

static struct usb_device *mf_match;

static bool minifuse_product(u16 product)
{
	switch (product) {
	case 0xaf70:
	case 0xaf80:
	case 0xaf82:
	case 0xaf90:
	case 0xaf92:
		return true;
	default:
		return false;
	}
}

static int find_minifuse(struct usb_device *udev, void *data)
{
	u16 vendor = le16_to_cpu(udev->descriptor.idVendor);
	u16 product = le16_to_cpu(udev->descriptor.idProduct);

	if (vendor == MINIFUSE_VID && minifuse_product(product)) {
		mf_match = usb_get_dev(udev);
		return 1;
	}
	return 0;
}

static ssize_t mf_write(struct file *file, const char __user *user_buf,
			size_t count, loff_t *ppos)
{
	char buf[32];
	size_t len = min_t(size_t, count, sizeof(buf) - 1);
	unsigned int value = 0;
	int enable = 0;
	u8 *payload;
	int ret;

	if (copy_from_user(buf, user_buf, len))
		return -EFAULT;
	buf[len] = '\0';

	mf_match = NULL;
	usb_for_each_dev(NULL, find_minifuse);
	if (!mf_match)
		return -ENODEV;
	if (sscanf(buf, "%x %d", &value, &enable) != 2 || value > 0xffff) {
		usb_put_dev(mf_match);
		return -EINVAL;
	}

	payload = kmalloc(2, GFP_KERNEL);
	if (!payload) {
		usb_put_dev(mf_match);
		return -ENOMEM;
	}
	payload[0] = enable ? 1 : 0;
	payload[1] = 0;
	ret = usb_control_msg(mf_match, usb_sndctrlpipe(mf_match, 0), 0x22,
			      0x21, value, 0, payload, 2, 200);
	kfree(payload);
	usb_put_dev(mf_match);
	if (ret < 0)
		return ret;
	return count;
}

static const struct file_operations mf_fops = {
	.owner = THIS_MODULE,
	.write = mf_write,
};

static struct miscdevice mf_misc = {
	.minor = MISC_DYNAMIC_MINOR,
	.name = "minifuse_cmd",
	.fops = &mf_fops,
	.mode = 0666,
};

static int __init mf_init(void)
{
	return misc_register(&mf_misc);
}

static void __exit mf_exit(void)
{
	misc_deregister(&mf_misc);
}

module_init(mf_init);
module_exit(mf_exit);

MODULE_LICENSE("GPL");
MODULE_DESCRIPTION("MiniFuse feature commands without dropping the audio driver");
MODULE_AUTHOR("MiniFuse Control");
