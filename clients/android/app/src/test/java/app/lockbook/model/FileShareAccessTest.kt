package app.lockbook.model

import net.lockbook.File
import net.lockbook.File.ShareMode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class FileShareAccessTest {
    @Test
    fun `direct shares win before nearest ancestors regardless of permission strength`() {
        val outer = folder("Outer", "root", share("alex", ShareMode.Write), share("blair", ShareMode.Write))
        val inner = folder("Inner", outer.id, share("Blair", ShareMode.Read), share("casey", ShareMode.Write))
        val file = folder("Selected", inner.id, share("Alex", ShareMode.Read))
        val files = listOf(file, inner, outer).associateBy { it.id }

        val access = fileShareAccess(file, files, currentUsername = "owner")

        assertEquals(
            listOf(
                FileShareRecipient("casey", ShareMode.Write, "/Outer/Inner/"),
                FileShareRecipient("Alex", ShareMode.Read),
                FileShareRecipient("Blair", ShareMode.Read, "/Outer/Inner/"),
            ),
            access.recipients,
        )
    }

    @Test
    fun `incoming access keeps the owner visible and hides self and unknown usernames`() {
        val parent = folder("Parent", "root", share("ME", ShareMode.Read), share("<unknown>", ShareMode.Read))
        val file = folder("Selected", parent.id)
        val files = listOf(parent, file).associateBy { it.id }

        val access = fileShareAccess(file, files, currentUsername = "me")

        assertEquals(listOf(FileShareRecipient("owner", mode = null)), access.recipients)
        assertTrue(access.sharedWithMe)
    }

    private fun folder(
        name: String,
        parentId: String,
        vararg grants: File.Share,
    ): File =
        File().apply {
            id = name
            parent = parentId
            this.name = name
            owner = "owner"
            type = File.FileType.Folder
            shares = arrayOf(*grants)
        }

    private fun share(
        username: String,
        mode: ShareMode,
    ): File.Share =
        File.Share().apply {
            sharedBy = "owner"
            sharedWith = username
            this.mode = mode
        }
}
