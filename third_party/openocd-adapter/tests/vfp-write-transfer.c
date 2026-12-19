/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Execute the production transaction against independent physical bit storage. */
#include <assert.h>
#include <inttypes.h>
#include <stdio.h>
#include "armv8_debugtui_vfp_write.h"

struct fixture {
	uint32_t gpr[2], dspsr, dlr, dscr, midr, hcptr, mvfr0, mvfr1, fpexc;
	unsigned int debug_reads, midr_reads, change_midr_at;
	uint32_t debug_change, dlr_change;
	uint64_t d[32];
	unsigned int operations, fail_at, writes, corrupt_restore;
	bool fail_after_commit, control, corrupt_payload;
	uint32_t fpscr, flip_fpscr, dscr_after_change;
	unsigned int fpscr_reads, vmsr_at;
	unsigned int changed, corrupt_data;
};

static int read_gpr(void *context, unsigned int reg, uint32_t *value)
{
	struct fixture *f = context;
	assert(reg < 2);
	if (++f->operations == f->fail_at)
		return -7;
	*value = f->gpr[reg];
	return 0;
}

static int write_gpr(void *context, unsigned int reg, uint32_t value)
{
	struct fixture *f = context;
	assert(reg < 2);
	if (++f->operations == f->fail_at)
		return -7;
	bool corrupt = f->writes && f->corrupt_restore == reg + 1 &&
		value == (reg ? UINT32_C(0x55667788) : UINT32_C(0x11223344));
	if (f->corrupt_payload && value != UINT32_C(0x11223344))
		corrupt = true;
	f->gpr[reg] = value ^ (corrupt ? 1 : 0);
	return 0;
}

static int execute(void *context, uint32_t opcode)
{
	struct fixture *f = context;
	bool write = (opcode & UINT32_C(0xfff00fd0)) == UINT32_C(0xec400b10);
	bool vmsr = opcode == UINT32_C(0xeee10a10); /* VMSR FPSCR,R0 only */
	if (++f->operations == f->fail_at && !((write || vmsr) && f->fail_after_commit))
		return -7;
	if (vmsr) {
		assert(f->control && !f->writes && f->fpscr_reads == 1 && f->midr_reads == 3);
		f->vmsr_at = f->operations;
		f->fpscr = f->gpr[0] ^ f->flip_fpscr;
		f->writes++;
		return f->operations == f->fail_at ? -7 : 0;
	}
	if (opcode == DEBUGTUI_READ_DSPSR)
		f->gpr[0] = f->dspsr ^ (f->writes && f->changed == 1 ? 1u << 26 : 0);
	else if (opcode == DEBUGTUI_BANKED_READ_DLR)
		f->gpr[0] = f->dlr ^ (f->writes ? f->dlr_change : 0);
	else if (opcode == DEBUGTUI_READ_HCPTR)
		f->gpr[0] = f->hcptr ^ (f->writes && f->changed == 2 ? 1u << 15 : 0);
	else if ((opcode & UINT32_C(0xfff00fff)) == DEBUGTUI_VMRS(0)) {
		switch ((opcode >> 16) & 15) {
		case 1:
			assert(f->control && opcode == UINT32_C(0xeef10a10));
			f->fpscr_reads++;
			f->gpr[0] = f->fpscr;
			break;
		case 7: f->gpr[0] = f->mvfr0 ^ (f->writes && f->changed == 3 ? 1u << 28 : 0); break;
		case 6: f->gpr[0] = f->mvfr1 ^ (f->writes && f->changed == 4 ? 1u << 28 : 0); break;
		case 8: f->gpr[0] = f->fpexc ^ (f->writes && f->changed == 5 ? 1u << 30 : 0); break;
		default: assert(false); /* No control writes or unrelated instructions. */
		}
	} else {
		assert(!f->control);
		unsigned int index = (opcode & 15) | ((opcode & 32) >> 1);
		assert(index < 32);
		if (write) {
			f->d[index] = ((uint64_t)f->gpr[1] << 32) | f->gpr[0];
			f->writes++;
			if (f->operations == f->fail_at)
				return -7; /* The failed execute actually changed physical data. */
		} else {
			assert((opcode & UINT32_C(0xfff00fd0)) == UINT32_C(0xec500b10));
			uint64_t value = f->d[index];
			if (f->writes && f->corrupt_data == index + 1)
				value ^= UINT64_C(0x100000000);
			f->gpr[0] = (uint32_t)value;
			f->gpr[1] = value >> 32;
		}
	}
	return 0;
}

static int read_debug(void *context, uint32_t offset, uint32_t *value)
{
	struct fixture *f = context;
	if (++f->operations == f->fail_at)
		return -7;
	if (offset == DEBUGTUI_BANKED_DSCR) {
		f->debug_reads++;
		*value = f->dscr ^ (f->writes && f->changed == 8 ? 1u << 8 : 0);
		if (f->writes)
			*value ^= f->dscr_after_change;
		if (f->debug_reads == 4)
			*value ^= f->debug_change;
	} else {
		assert(offset == DEBUGTUI_BANKED_MIDR);
		*value = f->midr ^ (f->writes && f->changed == 9 ? 1u << 4 : 0);
		if (++f->midr_reads == f->change_midr_at)
			*value ^= 1; /* Same D13 part, different revision. */
	}
	return 0;
}
static struct fixture fresh(void)
{
	struct fixture f = {.gpr = {0x11223344, 0x55667788}, .dspsr = 0xa200041a,
		.midr = 0x411fd134, .dscr = 0x01050213, .dlr = 0x81234568, .mvfr0 = 0x10110222, .mvfr1 = 0x12111111, .fpexc = 0x40000700};
	for (unsigned int i = 0; i < 32; i++)
		f.d[i] = UINT64_C(0xfedcba9876543200) + i;
	return f;
}

static struct armv8_debugtui_banked_io io_for(struct fixture *f)
{
	return (struct armv8_debugtui_banked_io){.core = {.context = f, .read_gpr = read_gpr,
		.write_gpr = write_gpr, .execute = execute}, .read_debug = read_debug};
}

static int transfer_midr(struct fixture *f, const char *name, const char *raw, const char *expected_midr,
	struct armv8_debugtui_vfp_write_result *result, bool *sent, bool *uncertain)
{
	struct armv8_debugtui_vfp_write_request request;
	assert(armv8_debugtui_vfp_write_request(name, raw, expected_midr, &request));
	struct armv8_debugtui_banked_io io = io_for(f);
	return armv8_debugtui_vfp_write_transfer(&io, &request, result, sent, uncertain);
}

static int transfer(struct fixture *f, const char *name, const char *raw,
	struct armv8_debugtui_vfp_write_result *result, bool *sent, bool *uncertain)
{
	return transfer_midr(f, name, raw, "0x411fd134", result, sent, uncertain);
}

static const char *const raw_values[] = {
	"0x7fa12345", "0xfff0123456789abc", "0x8123456789abcdef7ff0123456789abc",
};

/* Every view must stop after the two external proof reads. No instruction,
 * scratch modification, storage write or published receipt is acceptable. */
static void check_writer_refused(uint32_t actual, const char *expected, int refusal)
{
	for (unsigned int kind = 0; kind < 3; kind++) {
		for (unsigned int index = 0; index < (kind == 2 ? 16u : 32u); index++) {
			struct fixture f = fresh(), before = f;
			f.midr = actual;
			char name[4];
			snprintf(name, sizeof(name), "%c%u", "sdq"[kind], index);
			struct armv8_debugtui_vfp_write_result result;
			unsigned char untouched[sizeof(result)];
			memset(&result, 0xa5, sizeof(result));
			memcpy(untouched, &result, sizeof(result));
			bool sent = true, uncertain = true;
			int status = transfer_midr(&f, name, raw_values[kind], expected, &result, &sent, &uncertain);
			assert(status == refusal && !sent && !uncertain && !f.writes);
			assert(!strcmp(armv8_debugtui_vfp_write_reason(status),
				refusal == DEBUGTUI_VFP_IDENTITY_CHANGED ? "identity-changed" : "writer-unsupported"));
			assert(f.operations == 2 && f.debug_reads == 1 && f.midr_reads == 1);
			assert(!memcmp(f.d, before.d, sizeof(f.d)) && !memcmp(f.gpr, before.gpr, sizeof(f.gpr)));
			assert(!memcmp(untouched, &result, sizeof(result)));
		}
	}
}

static struct fixture fresh_control(bool simd)
{
	struct fixture f = fresh();
	f.control = true;
	f.fpscr = simd ? 0xa840009f : 0xa040009f;
	if (!simd) {
		f.mvfr0 = 0x10110021;
		f.mvfr1 = 0x11000011;
	}
	return f;
}

static int write_fpscr(struct fixture *f, const struct armv8_debugtui_vfp_control_write_request *request,
	struct armv8_debugtui_vfp_control_write_result *result, bool *sent, bool *uncertain)
{
	struct armv8_debugtui_banked_io io = io_for(f);
	return armv8_debugtui_vfp_control_write_transfer(&io, request, result, sent, uncertain);
}

static void no_receipt(struct fixture *f, const struct armv8_debugtui_vfp_control_write_request *request,
	int expected, bool attempted)
{
	struct armv8_debugtui_vfp_control_write_result result;
	unsigned char untouched[sizeof(result)];
	memset(&result, 0xa5, sizeof(result));
	memcpy(untouched, &result, sizeof(result));
	bool sent = !attempted, uncertain = expected > 0;
	struct fixture before = *f;
	int status = write_fpscr(f, request, &result, &sent, &uncertain);
	assert(status == expected && uncertain == (expected < 0) && sent == attempted);
	assert(!memcmp(untouched, &result, sizeof(result)) && !memcmp(f->d, before.d, sizeof(f->d)));
	assert(f->writes <= 1);
	if (!attempted)
		assert(!f->writes && f->fpscr == before.fpscr);
	if (!uncertain)
		assert(!memcmp(f->gpr, before.gpr, sizeof(f->gpr)));
	if (expected == DEBUGTUI_VFP_IDENTITY_CHANGED)
		assert(f->operations == 2 && !strcmp(armv8_debugtui_vfp_write_reason(status), "identity-changed"));
}

static void check_fpscr(const char *midr)
{
	struct armv8_debugtui_vfp_control_write_request request;
	struct armv8_debugtui_vfp_control_write_result result;
	bool sent, uncertain;
	const char *mask = "0x04000000", *zero = "0x00000000";
	const char *proof[] = {"0x00050200", "0xa200041a", "0x81234568", "0x00000000",
		"0x10110222", "0x12111111", "0x40000700"};
	assert(!strcmp(DEBUGTUI_VFP_CONTROL_WRITE_PROTOCOL,
		"debugtui-armv8-vfp-write-3 fpscr raw32 vmsr vmrs fresh-merge external-identity current-el scratch-readback no-enable stop-on-fault expected-proof"));
	const char *names[] = {"fpexc", "cpacr", "FPSCR", "fpscr ", "fpsid", "s0", "d0", "q0", ""};
	for (unsigned int i = 0; i < sizeof(names) / sizeof(names[0]); i++)
		assert(!armv8_debugtui_vfp_control_write_request(names[i], mask, zero, midr, proof, &request));
	const char *invalid[] = {"", "0", "0x0", "0X04000000", "0x0400000", "0x004000000", "0x0400000;",
		"0x0400000g", "-0x04000000", "0x04000000 ", " 0x04000000"};
	for (unsigned int i = 0; i < sizeof(invalid) / sizeof(invalid[0]); i++) {
		assert(!armv8_debugtui_vfp_control_write_request("fpscr", invalid[i], zero, midr, proof, &request));
		assert(!armv8_debugtui_vfp_control_write_request("fpscr", mask, invalid[i], midr, proof, &request));
		assert(!armv8_debugtui_vfp_control_write_request("fpscr", mask, zero, invalid[i], proof, &request));
	}
	assert(!armv8_debugtui_vfp_control_write_request("fpscr", mask, zero, NULL, proof, &request));
	assert(!armv8_debugtui_vfp_control_write_request("fpscr", mask, zero, "0x410fd034", proof, &request));
	const char *masks[] = {"0x00000000", "0x00400000", "0x00800000", "0x08000000", "0x80000000",
		"0x00000001", "0x03000000", "0x07c00000", "0xffffffff"};
	for (unsigned int i = 0; i < sizeof(masks) / sizeof(masks[0]); i++)
		assert(!armv8_debugtui_vfp_control_write_request("fpscr", masks[i], zero, midr, proof, &request));
	assert(!armv8_debugtui_vfp_control_write_request("fpscr", mask, "0x04000001", midr, proof, &request));
	assert(!armv8_debugtui_vfp_control_write_request("fpscr", "0x00c00000", "0x00000003", midr, proof, &request));
	assert(!armv8_debugtui_vfp_control_write_request("fpscr", mask, zero, midr, NULL, &request));
	for (unsigned int i = 0; i < sizeof(proof) / sizeof(proof[0]); i++) {
		const char *saved = proof[i];
		proof[i] = "0x1";
		assert(!armv8_debugtui_vfp_control_write_request("fpscr", mask, zero, midr, proof, &request));
		proof[i] = saved;
	}
	const uint32_t fields[] = {0x04000000, 0x02000000, 0x01000000, 0x00c00000};
	unsigned int operations = 0, send_at = 0;
	for (unsigned int simd = 0; simd <= 1; simd++) {
		proof[4] = simd ? "0x10110222" : "0x10110021";
		proof[5] = simd ? "0x12111111" : "0x11000011";
		uint32_t implemented = simd ? 0xffc0009f : 0xf7c0009f;
		for (unsigned int i = 0; i < 4; i++) {
			for (unsigned int j = 0; j < (i == 3 ? 4u : 2u); j++) {
				uint32_t bits = j * (i == 3 ? 0x00400000u : fields[i]);
				char field[11], raw[11];
				snprintf(field, sizeof(field), "0x%08" PRIx32, fields[i]);
				snprintf(raw, sizeof(raw), "0x%08" PRIx32, bits);
				assert(armv8_debugtui_vfp_control_write_request("fpscr", field, raw, midr, proof, &request));
				struct fixture f = fresh_control(simd);
				f.fpscr = implemented & ~bits;
				f.dscr_after_change = 3u << 29; /* transport flags can change */
				struct fixture before = f;
				assert(write_fpscr(&f, &request, &result, &sent, &uncertain) == 0 && sent && !uncertain);
				assert(f.writes == 1 && f.fpscr_reads == 2 && f.fpscr == ((implemented & ~fields[i]) | bits));
				assert(result.before.words[0] == before.fpscr && result.observed.words[0] == f.fpscr);
				assert(result.expected == f.fpscr && result.before.midr == f.midr && result.observed.midr == f.midr);
				assert(result.before.dscr == f.dscr && result.observed.dscr == (f.dscr ^ f.dscr_after_change));
				assert(result.before.mvfr0 == f.mvfr0 && result.before.mvfr1 == f.mvfr1 && result.before.neon == simd);
				assert(result.before.fpexc == f.fpexc && result.before.hcptr == f.hcptr);
				assert(result.before.dspsr == f.dspsr && result.before.dlr == f.dlr);
				assert(!memcmp(f.gpr, before.gpr, sizeof(f.gpr)) && !memcmp(f.d, before.d, sizeof(f.d)));
				operations = f.operations;
				send_at = f.vmsr_at;
			}
		}
		assert(armv8_debugtui_vfp_control_write_request("fpscr", mask, mask, midr, proof, &request));
		for (unsigned int bit = 0; bit < 32; bit++) {
			uint32_t flip = UINT32_C(1) << bit;
			struct fixture f = fresh_control(simd);
			if (!(flip & implemented)) {
				f.fpscr |= flip;
				no_receipt(&f, &request, DEBUGTUI_VFP_UNSUPPORTED, false);
				f = fresh_control(simd); f.flip_fpscr = flip;
				no_receipt(&f, &request, -1, true);
			} else {
				f.flip_fpscr = flip;
				assert(write_fpscr(&f, &request, &result, &sent, &uncertain) == DEBUGTUI_VFP_WRITE_MISMATCH);
				assert(sent && !uncertain && f.writes == 1 && (result.expected ^ result.observed.words[0]) == flip);
			}
		}
	}
	assert(operations && send_at);
	for (unsigned int at = 1; at <= operations; at++) {
		struct fixture f = fresh_control(true); f.fail_at = at;
		no_receipt(&f, &request, -7, at >= send_at);
		assert(f.operations == at && f.writes == (unsigned int)(at > send_at));
	}
	struct fixture f = fresh_control(true); f.fail_at = send_at; f.fail_after_commit = true;
	no_receipt(&f, &request, -7, true);
	assert(f.writes == 1 && f.operations == send_at);
	for (unsigned int at = 1; at <= 5; at++) {
		f = fresh_control(true); f.change_midr_at = at;
		no_receipt(&f, &request, at == 1 ? DEBUGTUI_VFP_IDENTITY_CHANGED : -1, at > 3);
		assert(f.midr_reads == at);
	}
	f = fresh_control(true); f.midr = f.midr == 0x410fd161 ? 0x411fd134 : 0x410fd161;
	no_receipt(&f, &request, DEBUGTUI_VFP_IDENTITY_CHANGED, false);
	for (unsigned int el = 0; el < 2; el++) {
		f = fresh_control(true); f.dscr = 0x01050013 | el << 8;
		no_receipt(&f, &request, DEBUGTUI_VFP_RESTRICTED, false);
		assert(f.operations == 2);
	}
	f = fresh_control(true); f.dscr |= 1u << 15;
	no_receipt(&f, &request, DEBUGTUI_VFP_UNSUPPORTED, false);
	f = fresh_control(true); f.dscr |= 1u << 6;
	no_receipt(&f, &request, -1, false);
	f = fresh_control(true); f.hcptr = 1u << 10;
	no_receipt(&f, &request, DEBUGTUI_VFP_RESTRICTED, false);
	f = fresh_control(true); f.mvfr1 |= 2u << 12;
	no_receipt(&f, &request, DEBUGTUI_VFP_UNSUPPORTED, false);
	f = fresh_control(true); f.fpexc = 0x700;
	no_receipt(&f, &request, DEBUGTUI_VFP_DISABLED, false);
	f = fresh_control(true); f.fpexc ^= 1;
	no_receipt(&f, &request, DEBUGTUI_VFP_UNSUPPORTED, false);
	assert(!f.fpscr_reads);
	/* Same MIDR, permissions and capacity, but the stopped PC changed before dispatch. */
	f = fresh_control(true); f.dlr ^= 4;
	no_receipt(&f, &request, DEBUGTUI_VFP_CONTEXT_CHANGED, false);
	assert(f.fpscr_reads == 1 && f.midr_reads == 2);
	assert(!strcmp(armv8_debugtui_vfp_write_reason(DEBUGTUI_VFP_CONTEXT_CHANGED), "context-changed"));
	f = fresh_control(true); f.dspsr ^= 1u << 26;
	no_receipt(&f, &request, DEBUGTUI_VFP_CONTEXT_CHANGED, false);
	f = fresh_control(true); f.corrupt_payload = true;
	no_receipt(&f, &request, -1, false);
	f = fresh_control(true); f.corrupt_restore = 1;
	no_receipt(&f, &request, -1, true);
	f = fresh_control(true); f.dlr_change = 4;
	no_receipt(&f, &request, -1, true);
	for (unsigned int change = 1; change <= 5; change++) {
		f = fresh_control(true); f.changed = change;
		no_receipt(&f, &request, -1, true);
	}
	for (unsigned int bit = 0; bit < 32; bit++) {
		if (!((UINT32_C(1) << bit) & UINT32_C(0x0005bf00)))
			continue;
		f = fresh_control(true); f.debug_change = 1u << bit;
		no_receipt(&f, &request, -1, false);
		f = fresh_control(true); f.dscr_after_change = 1u << bit;
		no_receipt(&f, &request, -1, true);
	}
	assert(armv8_debugtui_vfp_control_write_request("fpscr", mask, zero, "0x410fd162", proof, &request));
	f = fresh_control(true); f.midr = 0x410fd162;
	no_receipt(&f, &request, DEBUGTUI_VFP_UNSUPPORTED, false);
	assert(f.operations == 2);
	printf("PASS: v3 FPSCR %s, 20 field writes, SP-only/SIMD bit masks, %u fault points, stable proofs and refusals\n",
		midr, operations);
}

int main(void)
{
	check_fpscr("0x411fd134");
	struct armv8_debugtui_vfp_write_request request;
	const char *invalid[] = {"s32", "s01", "S0", "s-1", "d32", "q16", "d01", "fpscr", "fpexc", "mvfr0", ""};
	for (unsigned int i = 0; i < sizeof(invalid) / sizeof(invalid[0]); i++) {
		assert(!armv8_debugtui_vfp_write_request(invalid[i], "0x00000000", NULL, &request));
		assert(!armv8_debugtui_vfp_write_request(invalid[i], "0x00000000", "0x411fd134", &request));
	}
	const char *bad_raw[] = {"0", "0x0", "0x000000000", "0x0000000g", "0x1234567;", "0X12345678", "-0x12345678", "0x12345678\n"};
	for (unsigned int i = 0; i < sizeof(bad_raw) / sizeof(bad_raw[0]); i++)
		assert(!armv8_debugtui_vfp_write_request("s0", bad_raw[i], "0x411fd134", &request));
	const char *bad_midr[] = {"", "0", "0x00000000", "0x411fd13", "0x0411fd134", "0X411FD134", "0x411fd13g",
		"0x411fd134 ", "+0x411fd134", "0x411fd13;", "0x410fd034", "0x510fd161", "0x410ed161"};
	for (unsigned int i = 0; i < sizeof(bad_midr) / sizeof(bad_midr[0]); i++)
		assert(!armv8_debugtui_vfp_write_request("s0", "0x00000000", bad_midr[i], &request));
	check_writer_refused(0x410fd161, NULL, DEBUGTUI_VFP_UNSUPPORTED);
	check_writer_refused(0x410fd161, "0x410FD161", DEBUGTUI_VFP_UNSUPPORTED);
	check_writer_refused(0x410fd161, "0x411fd134", DEBUGTUI_VFP_IDENTITY_CHANGED);
	check_writer_refused(0x411fd134, "0x410fd161", DEBUGTUI_VFP_IDENTITY_CHANGED);
	check_writer_refused(0x411fd134, "0x411fd135", DEBUGTUI_VFP_IDENTITY_CHANGED);
	check_writer_refused(0x411fd134, "0x410fd134", DEBUGTUI_VFP_IDENTITY_CHANGED);
	struct fixture legacy = fresh();
	struct armv8_debugtui_vfp_write_result receipt;
	bool legacy_sent = false, legacy_uncertain = true;
	assert(transfer_midr(&legacy, "s0", "0x80000000", NULL, &receipt, &legacy_sent, &legacy_uncertain) == 0);
	assert(legacy_sent && !legacy_uncertain && legacy.writes == 1 && receipt.observed.midr == legacy.midr);
	/* Independently assembled VMOV Dn,R0,R1, low and high register banks. */
	assert(ARMV5_T_MCRR(11, 1, 0, 1, 0) == UINT32_C(0xec410b10));
	assert(ARMV5_T_MCRR(11, 3, 0, 1, 15) == UINT32_C(0xec410b3f));
	for (unsigned int kind = 0; kind < 3; kind++) {
		unsigned int count = kind == 2 ? 16 : 32;
		for (unsigned int index = 0; index < count; index++) {
			struct fixture f = fresh(), before = f;
			char name[4];
			snprintf(name, sizeof(name), "%c%u", "sdq"[kind], index);
			const char *raw = raw_values[kind];
			unsigned int d = kind == 0 ? index / 2 : kind == 1 ? index : index * 2;
			uint64_t expected[32]; memcpy(expected, before.d, sizeof(expected));
			if (kind == 0) {
				unsigned int shift = (index % 2) * 32;
				expected[d] = (expected[d] & ~(UINT64_C(0xffffffff) << shift)) | (UINT64_C(0x7fa12345) << shift);
			} else if (kind == 1) expected[d] = UINT64_C(0xfff0123456789abc);
			else { expected[d] = UINT64_C(0x7ff0123456789abc); expected[d + 1] = UINT64_C(0x8123456789abcdef); }
			struct armv8_debugtui_vfp_write_result result;
			bool sent = false, uncertain = true;
			assert(transfer(&f, name, raw, &result, &sent, &uncertain) == 0 && sent && !uncertain);
			assert(f.writes == (kind == 2 ? 2u : 1u) && f.operations == (kind == 2 ? 168u : 157u));
			assert(!memcmp(f.d, expected, sizeof(expected)) && !memcmp(f.gpr, before.gpr, sizeof(f.gpr)));
			unsigned int pair = d / 2;
			assert(result.before.words[0] == before.d[pair * 2] && result.before.words[1] == before.d[pair * 2 + 1]);
			assert(result.expected[0] == expected[pair * 2] && result.expected[1] == expected[pair * 2 + 1]);
			assert(!memcmp(result.expected, result.observed.words, sizeof(result.expected)));
		}
	}
	for (unsigned int failure = 1; failure <= 168; failure++) {
		struct fixture f = fresh(); f.fail_at = failure;
		struct armv8_debugtui_vfp_write_result result = {.expected = {11, 22}};
		bool sent = false, uncertain = false;
		assert(transfer(&f, "q15", "0x0123456789abcdeffedcba9876543210", &result, &sent, &uncertain) == -7);
		assert(uncertain && f.operations == failure && result.expected[0] == 11 && result.expected[1] == 22);
		assert(f.writes <= 2 && sent == (failure >= 80));
	}
	/* Lose the original identity after the pair sample, between Q lanes,
	 * or during readback. Never issue another write or return a receipt. */
	for (unsigned int at = 3; at <= 6; at++) {
		struct fixture f = fresh(); f.change_midr_at = at;
		struct armv8_debugtui_vfp_write_result result = {.expected = {11, 22}};
		bool sent = false, uncertain = false;
		assert(transfer(&f, "q15", raw_values[2], &result, &sent, &uncertain) == -1 && uncertain);
		assert(f.midr_reads == at && f.writes == (at == 3 ? 0u : at == 4 ? 1u : 2u));
		assert(sent == (at > 3) && result.expected[0] == 11 && result.expected[1] == 22);
		assert(!memcmp(f.gpr, fresh().gpr, sizeof(f.gpr)));
		if (at == 3) assert(!memcmp(f.d, fresh().d, sizeof(f.d)));
		if (at == 4) assert(f.d[31] == fresh().d[31]);
	}
	/* Failure after the first or second physical write: no replay or rollback. */
	for (unsigned int lane = 0; lane < 2; lane++) {
		struct fixture f = fresh(); f.fail_at = 80 + lane * 11; f.fail_after_commit = true;
		struct armv8_debugtui_vfp_write_result result = {.expected = {11, 22}};
		bool sent = false, uncertain = false;
		assert(transfer(&f, "q15", "0x0123456789abcdeffedcba9876543210", &result, &sent, &uncertain) == -7);
		assert(sent && uncertain && f.writes == lane + 1 && f.operations == f.fail_at);
		assert(f.d[30] == UINT64_C(0xfedcba9876543210));
		assert(f.d[31] == (lane ? UINT64_C(0x0123456789abcdef) : fresh().d[31]));
	}
	for (unsigned int changed = 1; changed <= 10; changed++) {
		struct fixture f = fresh();
		if (changed <= 5 || changed == 8 || changed == 9) f.changed = changed;
		else if (changed == 10) f.dlr_change = 1u << 4;
		else f.corrupt_restore = changed - 5;
		struct armv8_debugtui_vfp_write_result result = {.expected = {11, 22}};
		bool sent = false, uncertain = false;
		assert(transfer(&f, "s31", "0x80000000", &result, &sent, &uncertain) != 0);
		assert(sent && uncertain && f.writes == 1 && result.expected[0] == 11 && result.expected[1] == 22);
	}
	/* Check the entire pair, including a sibling outside the selected S lane. */
	for (unsigned int index = 0; index < 2; index++) {
		struct fixture f = fresh(); f.corrupt_data = index + 1;
		struct armv8_debugtui_vfp_write_result result;
		bool sent = false, uncertain = true;
		assert(transfer(&f, "s0", "0x80000000", &result, &sent, &uncertain) == DEBUGTUI_VFP_WRITE_MISMATCH);
		assert(sent && !uncertain && f.writes == 1 && !memcmp(f.gpr, fresh().gpr, sizeof(f.gpr)));
	}
	for (unsigned int refused = 0; refused < 8; refused++) {
		struct fixture f = fresh(), before;
		const char *name = "d16", *raw = "0x0123456789abcdef";
		if (refused < 2) f.dscr = refused == 0 ? 0x01050013 : 0x01050113;
		if (refused == 2) f.hcptr = 1u << 10;
		if (refused == 3) f.fpexc &= ~(1u << 30);
		if (refused == 4 || refused == 5) {
			f.mvfr0 = 0x10110021; f.mvfr1 = 0x11000011;
			if (refused == 5) { name = "q0"; raw = "0x0123456789abcdeffedcba9876543210"; }
		}
		if (refused == 6) f.mvfr1 |= 2u << 12;
		if (refused == 7) f.midr ^= 1u << 4;
		before = f;
		struct armv8_debugtui_vfp_write_result result = {.expected = {11, 22}};
		bool sent = true, uncertain = true;
		assert(transfer(&f, name, raw, &result, &sent, &uncertain) > 0 && !sent && !uncertain);
		assert(f.writes == 0 && !memcmp(f.d, before.d, sizeof(f.d)) && !memcmp(f.gpr, before.gpr, sizeof(f.gpr)));
		assert(result.expected[0] == 11 && result.expected[1] == 22);
	}
	/* A changed current EL before the first write is uncertain, unsent and
	 * never retried. Saved Hyp DSPSR does not authorize lower-EL execution. */
	struct fixture changing = fresh(); changing.debug_change = 1u << 8;
	struct armv8_debugtui_vfp_write_result untouched = {.expected = {11, 22}};
	bool no_send = true, unsafe = false;
	assert(transfer(&changing, "s0", "0x80000000", &untouched, &no_send, &unsafe) < 0);
	assert(!no_send && unsafe && changing.writes == 0 && untouched.expected[0] == 11);
	/* D16 SP-only still supports raw D and all 32 S views; no float arithmetic. */
	struct fixture sp = fresh(); sp.mvfr0 = 0x10110021; sp.mvfr1 = 0x11000011;
	struct armv8_debugtui_vfp_write_result result;
	bool sent = false, uncertain = true;
	assert(transfer(&sp, "s31", "0x7FA12345", &result, &sent, &uncertain) == 0 && sent && !uncertain);
	assert(sp.d[15] == ((fresh().d[15] & UINT64_C(0xffffffff)) | UINT64_C(0x7fa1234500000000)));
	puts("PASS: 80 S/D/Q views, raw NaN/sign bits, fresh siblings, 168 fault points, partial Q writes, raw MIDR checks, legacy D13 and D16 refusal");
	return 0;
}
