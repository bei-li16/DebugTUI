/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Test-only AArch32 field packing for the four macros from the unpatched
 * upstream arm_opcodes.h. The transfer suites check independent opcode words.
 * All transaction logic comes from the hash-checked adapter headers. */
#ifndef REPLAY_ARM_OPCODES_H
#define REPLAY_ARM_OPCODES_H

#define ARMV4_5_MCR(cp, op1, rt, crn, crm, op2) \
	(UINT32_C(0xee000010) | ((op1) << 21) | ((crn) << 16) | ((rt) << 12) | \
	 ((cp) << 8) | ((op2) << 5) | (crm))
#define ARMV4_5_MRC(cp, op1, rt, crn, crm, op2) \
	(ARMV4_5_MCR(cp, op1, rt, crn, crm, op2) | UINT32_C(0x00100000))

#define ARMV5_T_MCRR(cp, op1, rt, rt2, crm) \
	(UINT32_C(0xec400000) | ((rt2) << 16) | ((rt) << 12) | ((cp) << 8) | \
	 ((op1) << 4) | (crm))
#define ARMV5_T_MRRC(cp, op1, rt, rt2, crm) \
	(ARMV5_T_MCRR(cp, op1, rt, rt2, crm) | UINT32_C(0x00100000))

#endif
