# cpu (MIT): branch and delay-slot cases that C cannot express. Each function returns a value
# that records which instructions ran (one bit each), so the C side checks it with CHECK_EQ.
	.set noreorder
	.set noat
	.text

# beq taken: the delay slot runs, the skipped instruction does not.
	.globl br_beq_taken
br_beq_taken:
	move	$v0, $zero
	beq	$zero, $zero, 1f
	ori	$v0, $v0, 1		# delay slot: runs
	ori	$v0, $v0, 2		# skipped
1:	jr	$ra
	ori	$v0, $v0, 4		# delay slot of jr: runs

# bne not taken: the delay slot still runs, then the next instruction.
	.globl br_bne_not_taken
br_bne_not_taken:
	move	$v0, $zero
	bne	$zero, $zero, 1f
	ori	$v0, $v0, 1
	ori	$v0, $v0, 2
1:	jr	$ra
	nop

# beql not taken: the delay slot is nullified.
	.globl br_beql_not_taken
br_beql_not_taken:
	move	$v0, $zero
	li	$t0, 1
	beql	$zero, $t0, 1f
	ori	$v0, $v0, 1		# nullified
	ori	$v0, $v0, 2		# runs
1:	jr	$ra
	nop

# bnel taken: the delay slot runs.
	.globl br_bnel_taken
br_bnel_taken:
	move	$v0, $zero
	li	$t0, 1
	bnel	$zero, $t0, 1f
	ori	$v0, $v0, 1		# runs
	ori	$v0, $v0, 2		# skipped
1:	jr	$ra
	nop

# blezl / bgtzl / bltzl / bgezl, each not taken (bit 0..3 would be set by a wrongly run slot),
# then each taken (bits 4..7 set by their slots).
	.globl br_likely_family
br_likely_family:
	move	$v0, $zero
	li	$t0, 5
	li	$t1, -5
	blezl	$t0, 1f
	ori	$v0, $v0, 0x01
1:	bgtzl	$t1, 2f
	ori	$v0, $v0, 0x02
2:	bltzl	$t0, 3f
	ori	$v0, $v0, 0x04
3:	bgezl	$t1, 4f
	ori	$v0, $v0, 0x08
4:	blezl	$t1, 5f
	ori	$v0, $v0, 0x10
5:	bgtzl	$t0, 6f
	ori	$v0, $v0, 0x20
6:	bltzl	$t1, 7f
	ori	$v0, $v0, 0x40
7:	bgezl	$t0, 8f
	ori	$v0, $v0, 0x80
8:	jr	$ra
	nop

# bltzall not taken: r31 is still written (the link happens either way) and the slot is
# nullified. Returns the link value minus the address of the instruction after the slot.
	.globl br_bltzall_link
br_bltzall_link:
	move	$t9, $ra
	li	$t0, 1
	bltzall	$t0, 1f
	nop				# nullified
2:	subu	$v0, $ra, $zero
	la	$t1, 2b
	subu	$v0, $v0, $t1		# 0 when ra = the address after the slot
	jr	$t9
	nop
1:	jr	$t9
	li	$v0, -1

# bgezal taken: link = the address after the delay slot.
	.globl br_bgezal_link
br_bgezal_link:
	move	$t9, $ra
	bgezal	$zero, 1f
	nop
2:	jr	$t9
	nop
1:	la	$t1, 2b
	jr	$t9
	subu	$v0, $ra, $t1		# delay slot: 0 when ra = 2b

# jalr with a link register other than ra.
	.globl br_jalr_rd
br_jalr_rd:
	la	$t0, 1f
	jalr	$t1, $t0
	nop
2:	jr	$ra
	nop
1:	la	$t2, 2b
	jr	$ra
	subu	$v0, $t1, $t2		# 0 when t1 = 2b

# A load followed at once by a use: no load delay slot on the Allegrex.
	.globl ld_no_delay
ld_no_delay:
	lw	$v0, 0($a0)
	addu	$v0, $v0, $v0
	jr	$ra
	nop

# LL/SC: an SC right after its LL stores and returns 1; *a0 ends as 0x1234. (Whether a
# successful SC clears the link for a second SC is not settled for the Allegrex: not tested.)
	.globl llsc
llsc:
	ll	$t0, 0($a0)
	li	$v0, 0x1234
	sc	$v0, 0($a0)
	jr	$ra
	nop
