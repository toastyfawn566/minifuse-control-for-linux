// SPDX-License-Identifier: GPL-2.0-only
/*
 * Read and set MiniFuse switches while snd-usb-audio keeps the card.
 * Userspace has to unbind the audio interfaces to do the same transfer,
 * and that is what mutes the microphone.
 *
 * Write "<wValue> <0|1>". wValue is (feature << 8) | channel.
 * MiniFuse 2: inst 1 is 0000, inst 2 is 0001, phantom is 0400, direct mono is 0500.
 * MiniFuse 4 phantom is 0300. MiniFuse 4 has no direct-mono switch.
 *
 * Read returns four fields, "0", "1", or "-" when that switch is not on this model:
 *   inst1 inst2 phantom direct
 */

#include <linux/fs.h>
#include <linux/kernel.h>
#include <linux/miscdevice.h>
#include <linux/module.h>
#include <linux/mutex.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/usb.h>

#define MINIFUSE_VID 0x1c75

static DEFINE_MUTEX(mf_lock);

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
	struct usb_device **found = data;
	u16 vendor = le16_to_cpu(udev->descriptor.idVendor);
	u16 product = le16_to_cpu(udev->descriptor.idProduct);

	if (vendor == MINIFUSE_VID && minifuse_product(product)) {
		*found = usb_get_dev(udev);
		return 1;
	}
	return 0;
}

static struct usb_device *take_minifuse(void)
{
	struct usb_device *found = NULL;

	usb_for_each_dev(&found, find_minifuse);
	return found;
}

/* Userspace may only touch the switches this app knows about. */
static bool allowed_switch(u16 product, u16 value)
{
	switch (value) {
	case 0x0000:
		return true;
	case 0x0001:
		return product != 0xaf80 && product != 0xaf82;
	case 0x0300:
		return product == 0xaf70;
	case 0x0400:
	case 0x0500:
		return product != 0xaf70;
	default:
		return false;
	}
}

static int mf_msg(struct usb_device *dev, bool out, u16 value, u8 *byte)
{
	u8 *payload;
	unsigned int pipe;
	u8 request, request_type;
	int ret;

	payload = kmalloc(2, GFP_KERNEL);
	if (!payload)
		return -ENOMEM;
	payload[0] = out ? *byte : 0;
	payload[1] = 0;
	if (out) {
		pipe = usb_sndctrlpipe(dev, 0);
		request = 0x22;
		request_type = 0x21;
	} else {
		pipe = usb_rcvctrlpipe(dev, 0);
		request = 0xa2;
		request_type = 0xa1;
	}
	ret = usb_control_msg(dev, pipe, request, request_type, value, 0, payload, 2, 200);
	if (ret == 2) {
		if (!out) {
			if (payload[0] > 1)
				ret = -EPROTO;
			else
				*byte = payload[0];
		}
		if (ret == 2)
			ret = 0;
	} else if (ret >= 0) {
		ret = -EPROTO;
	}
	kfree(payload);
	return ret;
}

static int bit_char(struct usb_device *dev, u16 value, bool present, char *out)
{
	u8 on = 0;
	int ret;

	if (!present) {
		*out = '-';
		return 0;
	}
	ret = mf_msg(dev, false, value, &on);
	if (ret)
		return ret;
	*out = on ? '1' : '0';
	return 0;
}

static ssize_t mf_read(struct file *file, char __user *user_buf, size_t count, loff_t *ppos)
{
	struct usb_device *dev;
	u16 product;
	char line[32];
	int len, ret;
	char inst0 = '-', inst1 = '-', phantom = '-', direct = '-';

	(void)file;
	if (*ppos)
		return 0;
	if (mutex_lock_interruptible(&mf_lock))
		return -ERESTARTSYS;
	dev = take_minifuse();
	if (!dev) {
		mutex_unlock(&mf_lock);
		return -ENODEV;
	}
	product = le16_to_cpu(dev->descriptor.idProduct);
	ret = bit_char(dev, 0x0000, true, &inst0);
	if (!ret)
		ret = bit_char(dev, 0x0001, product != 0xaf80 && product != 0xaf82, &inst1);
	if (!ret) {
		if (product == 0xaf70)
			ret = bit_char(dev, 0x0300, true, &phantom);
		else
			ret = bit_char(dev, 0x0400, true, &phantom);
	}
	if (!ret)
		ret = bit_char(dev, 0x0500, product != 0xaf70, &direct);
	usb_put_dev(dev);
	mutex_unlock(&mf_lock);
	if (ret)
		return ret;

	len = scnprintf(line, sizeof(line), "%c %c %c %c\n", inst0, inst1, phantom, direct);
	if ((size_t)len > count)
		return -EINVAL;
	if (copy_to_user(user_buf, line, len))
		return -EFAULT;
	*ppos = len;
	return len;
}

static ssize_t mf_write(struct file *file, const char __user *user_buf,
			size_t count, loff_t *ppos)
{
	struct usb_device *dev;
	char buf[32];
	size_t len = min_t(size_t, count, sizeof(buf) - 1);
	unsigned int value = 0;
	int enable = 0;
	u8 byte;
	int ret;

	(void)file;
	(void)ppos;
	if (copy_from_user(buf, user_buf, len))
		return -EFAULT;
	buf[len] = '\0';
	if (sscanf(buf, "%x %d", &value, &enable) != 2 || value > 0xffff)
		return -EINVAL;
	if (enable != 0 && enable != 1)
		return -EINVAL;

	if (mutex_lock_interruptible(&mf_lock))
		return -ERESTARTSYS;
	dev = take_minifuse();
	if (!dev) {
		mutex_unlock(&mf_lock);
		return -ENODEV;
	}
	if (!allowed_switch(le16_to_cpu(dev->descriptor.idProduct), (u16)value)) {
		usb_put_dev(dev);
		mutex_unlock(&mf_lock);
		return -EINVAL;
	}
	byte = enable;
	ret = mf_msg(dev, true, (u16)value, &byte);
	usb_put_dev(dev);
	mutex_unlock(&mf_lock);
	return ret < 0 ? ret : count;
}

static const struct file_operations mf_fops = {
	.owner = THIS_MODULE,
	.read = mf_read,
	.write = mf_write,
};

static struct miscdevice mf_misc = {
	.minor = MISC_DYNAMIC_MINOR,
	.name = "minifuse_cmd",
	.fops = &mf_fops,
	.mode = 0660,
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
